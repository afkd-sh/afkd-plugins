//! The gate that holds the **shipped `@afkd/telegram` plugin** — a manifest v2 provider whose
//! main kind is `service(telegram)`, shipped as a finished binary — to a real afkd: the
//! `afk` and `afkd` first on `PATH`, never a build, since a plugin is checked against the afkd
//! it will meet ([`afk_path`], [`afkd_path`]).
//!
//! - The **version** leg holds the `afk` and the `afkd` on `PATH` to 0.2.869 or later, the
//!   first that lets the plugin's handle and structs hold structs (`afk` installs and
//!   validates the manifest, `afkd` loads it), and fails naming the binary that is too old
//!   and the version it found.
//! - The **install** leg installs the tree the release holds and runs one message through it
//!   on a real daemon: its `on_claim` reacts (`set_message_reaction`), its run reads the
//!   fields of the `Update` it claims, the `Message` in it and the `Message` in that, and the
//!   env the plugin hands it, replies (`send_message`), edits the reply it got back
//!   (`edit_message_text`), sends a photo (`send_photo`), fetches the message's photo
//!   (`get_file`, `download_file`) and deletes the reply (`delete_message`), and its `on_done`
//!   reacts again, each as the `bot: telegram.Bot` its slot is passed, built from the service's
//!   own `token` and `base_url`; a message from a chat the service does not list starts
//!   nothing.
//! - The **updates** leg runs a service whose `allowed_updates` lists nine kinds — `message`,
//!   `edited_message`, `channel_post`, `callback_query`, `message_reaction`, `poll_answer`,
//!   `chat_member`, `chat_join_request` and `inline_query` — and whose `chats` lists the
//!   fixtures' chats and senders: each of the nine starts one run whose `on_run` writes the
//!   field the update arrived in (`update.callback_query.data`,
//!   `update.message_reaction.new_reaction`, `update.inline_query.query`, …), a kind left out
//!   (a `poll`, a `shipping_query`) is never asked of Telegram and starts nothing, and an update
//!   from a chat or a sender the service does not list starts no run.
//! - The **files** leg delivers a message carrying a photo and a `report.pdf` document, each
//!   seeded with binary bytes: its run finds both in `task/` byte for byte and `README.md`
//!   linking each by relative path, no temp file is left, the plugin's folder of the files is
//!   gone once the message is done, and the daemon drains clean.
//! - The **per-call** leg runs an interval service that sends a text and edits the message it
//!   got back, as the `telegram.Bot` its config writes: the plugin has no settings file.
//! - The **keyboard** leg runs a service that asks for `Message` and `Callback_Query`: its run
//!   replies with an inline keyboard of two rows (two callback buttons, one URL button); a
//!   button pressed on the fake starts a run that answers the query by its id
//!   (`answer_callback_query`, with an alert) and takes the keyboard off the message
//!   (`edit_message_reply_markup`), which the fake holds with no keyboard left.
//! - The **validate** legs hold `afk validate` to a `service(telegram)` that writes every
//!   setting and whose slots call every action with the parameters of each kind (an enum, a
//!   struct, a list, a file path, a file id, a URL), to refusing one without `token` or
//!   `chats`, to refusing a call of an action the plugin does not declare, the seven the
//!   actions of the Bot API replaced among them, and to refusing a returning action's result
//!   read as an error, which only an afkd that read the manifest's `returns` refuses.
//! - The **README** leg validates every `conf` fence of the plugin's README against the
//!   installed release, with every variable the fences read set by [`CONFIG_ENV`]: each a
//!   whole entry file.
//! - The **skill** leg runs one message whose run replies through the installed `telegram`
//!   skill, so the env a real daemon hands a run is the env the skill's scripts read.
//!
//! The Telegram is the plugin's own loopback fake ([`fake`]), which holds every request to the
//! Bot API: each leg ends with its record of refused requests empty. No leg touches a
//! network, every wait is bounded, and every spawn is held in a [`Daemon`].

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::fake::{
    png, recorded, recorded_update, FakeTelegram, BOT_ID, ELSEWHERE, GROUP, PRIVATE, TOKEN,
};
use common::*;
use serde_json::json;
use tempfile::TempDir;

// --- the shipped tree --------------------------------------------------------------

/// The plugin's name, as the manifest spells it and afkd places it.
const NAME: &str = "@afkd/telegram";

/// The plugin's root — the directory `afk install` takes, whose path this crate's own
/// mirrors under `drift/`. Canonicalized, so a staged copy and a report both name one path.
fn plugin_root() -> PathBuf {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../@afkd/telegram");
    std::fs::canonicalize(root).expect("the shipped plugin resolves")
}

/// The plugin's binary, built once per test binary the way the release builds it —
/// `cargo build --release --locked` in the plugin's own directory, for this host rather than
/// musl — since afkd never builds a plugin and a release ships it finished.
fn built_binary() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let status = Command::new("cargo")
            .args(["build", "--release", "--locked", "--quiet"])
            .current_dir(plugin_root())
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .status()
            .expect("run cargo");
        assert!(status.success(), "the plugin builds");
        plugin_root().join("target/release/afkd-telegram")
    })
}

/// Stage the release `tools/pack-release` packs under `dst` — the manifest, the binary and
/// the skill and the two licence texts, exactly what the release archive holds — and return
/// the staged root.
fn stage(dst: &Path) -> PathBuf {
    let status = Command::new(plugin_root().join("../../tools/pack-release"))
        .arg("telegram")
        .arg(dst)
        .arg(built_binary())
        .status()
        .expect("run tools/pack-release");
    assert!(status.success(), "tools/pack-release telegram");
    let staged = dst.join("afkd-telegram");
    for present in [
        "afkd-plugin.toml",
        "LICENSE-MIT",
        "LICENSE-APACHE",
        "afkd-telegram",
        "skills/telegram/SKILL.md",
        "skills/telegram/send_message.py",
        "skills/telegram/lib/telegram_api.py",
    ] {
        assert!(staged.join(present).exists(), "the release holds {present}");
    }
    for absent in [
        "Cargo.toml",
        "Cargo.lock",
        "src",
        "tests",
        "README.md",
        "target",
        "skills/telegram/lib/__pycache__",
    ] {
        assert!(
            !staged.join(absent).exists(),
            "the release holds no {absent}"
        );
    }
    staged
}

/// Every path under `dir`, relative and sorted, directories included.
fn tree_of(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("a directory entry").path();
            out.push(
                path.strip_prefix(root)
                    .expect("under root")
                    .to_string_lossy()
                    .into_owned(),
            );
            if path.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// `afk install <root>` into `home`, failing the leg with the full report unless the
/// plugin is placed.
fn install(home: &Path, root: &Path) {
    let out = run_subcommand_args(home, &["install", &root.display().to_string()]);
    assert!(
        out.status.success(),
        "`afk install {}` failed ({:?}):\n{}{}",
        root.display(),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        plugins_root(home).join(NAME).is_dir(),
        "the install placed {NAME}"
    );
}

/// A fresh `$HOME` with the release installed.
fn installed() -> TempDir {
    let home = TempDir::new().expect("tempdir");
    let stage_dir = TempDir::new().expect("tempdir");
    install(home.path(), &stage(stage_dir.path()));
    home
}

// --- the scenario ------------------------------------------------------------------

/// The message the service hands over: Anna's photo in the group, captioned in Japanese and
/// replying to Chen's question.
const MESSAGE: i64 = 4711;

/// The largest size of its photo, the one its handle lists.
const PHOTO: &str = "AgACAgQAAxkBAAISZ2cvPhoto_x";

/// The message from a chat no service lists, which must start nothing.
const STRANGER: i64 = 77;

/// What the run replies, and what it edits the reply to: wide CJK and an emoji.
const REPLY: &str = "見ました — deploying 🚀";
const EDITED: &str = "deployed ✓ — 完了";

/// The file the run sends: spaces, an em dash and wide CJK in its name.
const SHOT: &str = "dashboard — 監視.png";

/// The files, under the service's work dir, the slots and the run write.
const FIELDS: &str = "fields.txt";
const ENV: &str = "env.txt";
const CLAIMED: &str = "claimed.txt";
const DONE: &str = "done.txt";
const FETCHED: &str = "fetched.jpg";

/// Where a run of the files and skill legs writes the chat id and the reply's text it read
/// off `update.message`.
const UPDATE_TXT: &str = "update.txt";

/// What [`UPDATE_TXT`] holds: `update.message.chat.id` and `update.message.reply_to_message.text`
/// of the recorded message.
fn update_txt() -> String {
    format!("{GROUP} what broke? 何が壊れた 🤔\n")
}

/// How long a claim, a run or a finish may take. Generous, because it bounds a failure
/// rather than timing a success: the first beat is immediate.
const BUDGET: Duration = Duration::from_secs(30);

/// A fake holding the stranger's message, then Anna's, with Anna's photo downloadable, and
/// the id of the update Anna's message came in.
fn seed() -> (FakeTelegram, i64) {
    let fake = FakeTelegram::start();
    fake.deliver(recorded(ELSEWHERE, STRANGER));
    let update = fake.deliver(recorded(GROUP, MESSAGE));
    fake.seed_file(PHOTO, &png());
    (fake, update)
}

/// The service that drives the seeded message, `home` its work dir. It writes no `every`, so
/// the cadence is afkd's default and its first beat is at once. `on_claim` reacts 👀; the run
/// writes the fields of the update it claims, of the message in it and of the message that
/// replies to, to [`FIELDS`], a line each, and the env the plugin handed it to [`ENV`],
/// replies, edits the reply it got back, sends [`SHOT`], fetches the message's largest photo
/// to [`FETCHED`] and deletes the reply; `on_done` reacts 👍. Every action is checked for its
/// error. It keeps every run, because the leg counts the run dirs, where the default
/// `keep_runs on_fail` leaves nothing of a clean run.
fn service(home: &Path, base_url: &str) -> String {
    format!(
        r##"import "afkd"
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {{
  token     "{TOKEN}"
  chats     "{GROUP}", "{PRIVATE}"
  base_url  "{base_url}"
  keep_runs Always
  work_dir  "{home}"

  on_claim proc(bot: telegram.Bot, update: telegram.Update) {{
    message := update.message
    if message != nil {{
      match telegram.set_message_reaction(bot, chat_id="#{{int.to_str(message.chat.id)}}", message_id=message.message_id, reaction=[ telegram.ReactionType{{ type: Emoji, emoji: "👀" }} ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_message_reaction: #{{e.message}}")
      }}
    }} else {{
      fail("the update carries no message")
    }}
    $ echo claimed #{{update.id}} >> {CLAIMED}
  }}

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    $ echo id #{{update.id}} >> {FIELDS}
    $ echo key #{{update.key}} >> {FIELDS}
    $ echo update_id #{{int.to_str(update.update_id)}} >> {FIELDS}
    message := update.message
    if message != nil {{
      $ echo message_id #{{int.to_str(message.message_id)}} >> {FIELDS}
      $ echo chat #{{int.to_str(message.chat.id)}} >> {FIELDS}
      sender := message.from
      if sender != nil {{
        $ echo sender #{{int.to_str(sender.id)}} #{{sender.first_name}} >> {FIELDS}
      }}
      caption := message.caption
      if caption != nil {{
        $ echo caption #{{caption}} >> {FIELDS}
      }}
      earlier := message.reply_to_message
      if earlier != nil {{
        $ echo reply_to #{{int.to_str(earlier.message_id)}} >> {FIELDS}
        $ echo reply_text #{{earlier.text ?? ""}} >> {FIELDS}
      }}
      photos := message.photo
      if photos != nil {{
        for size in photos {{
          $ echo photo #{{size.file_id}} >> {FIELDS}
        }}
      }}
      $ printenv TELEGRAM_BOT_TOKEN TELEGRAM_API_URL TELEGRAM_CHAT_ID TELEGRAM_MESSAGE_ID > {ENV}
      chat := "#{{int.to_str(message.chat.id)}}"
      match telegram.send_message(bot, chat_id=chat, text="{REPLY}", reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }}) {{
        Ok(sent) => {{
          quoted := sent.reply_to_message
          if quoted != nil {{
            $ echo sent #{{int.to_str(sent.message_id)}} #{{int.to_str(quoted.message_id)}} >> {FIELDS}
          }}
          match telegram.edit_message_text(bot, chat_id=chat, message_id=sent.message_id, text="{EDITED}") {{
            Ok(_) => {{ }}
            Err(e) => fail("telegram.edit_message_text: #{{e.message}}")
          }}
          match telegram.send_photo(bot, chat_id=chat, photo="{home}/{SHOT}", caption="監視 ✓") {{
            Ok(shot) => {{
              sizes := shot.photo
              if sizes != nil {{
                for size in sizes {{
                  $ echo shot #{{size.file_id}} >> {FIELDS}
                }}
              }}
            }}
            Err(e) => fail("telegram.send_photo: #{{e.message}}")
          }}
          if photos != nil {{
            largest := photos[2]
            if largest != nil {{
              match telegram.get_file(bot, file_id=largest.file_id) {{
                Ok(info) => {{
                  path := info.file_path
                  if path != nil {{
                    match telegram.download_file(bot, path, "{home}/{FETCHED}") {{
                      Ok() => {{ }}
                      Err(e) => fail("telegram.download_file: #{{e.message}}")
                    }}
                  }} else {{
                    fail("telegram.get_file: the file has no path")
                  }}
                }}
                Err(e) => fail("telegram.get_file: #{{e.message}}")
              }}
            }} else {{
              fail("telegram.get_file: the message carries no third size")
            }}
          }} else {{
            fail("telegram.get_file: the message carries no photo")
          }}
          match telegram.delete_message(bot, chat_id=chat, message_id=sent.message_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.delete_message: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.send_message: #{{e.message}}")
      }}
    }} else {{
      fail("the update carries no message")
    }}
  }}

  on_done proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome) {{
    message := update.message
    if message != nil {{
      match telegram.set_message_reaction(bot, chat_id="#{{int.to_str(message.chat.id)}}", message_id=message.message_id, reaction=[ telegram.ReactionType{{ type: Emoji, emoji: "👍" }} ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_message_reaction: #{{e.message}}")
      }}
    }} else {{
      fail("the update carries no message")
    }}
    $ echo done #{{update.id}} >> {DONE}
  }}
}}
"##,
        home = home.display()
    )
}

/// Write `config` as `home`'s main config.
fn write_config(home: &Path, config: &str) {
    let conf = daemon_afk(home);
    std::fs::create_dir_all(conf.parent().expect("has parent")).expect("mk the config dir");
    std::fs::write(&conf, config).expect("write the config");
}

/// The credential a config reads from the daemon's environment
/// (`env.get("TELEGRAM_BOT_TOKEN")`), as the README's examples do.
const CONFIG_ENV: &[(&str, &str)] = &[("TELEGRAM_BOT_TOKEN", TOKEN)];

/// `afk validate` over `home`'s config, with [`CONFIG_ENV`] set: the exit code and the
/// report.
fn validate(home: &Path) -> (Option<i32>, String) {
    let out = run_subcommand_env(home, &["validate"], CONFIG_ENV);
    (
        out.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// The run dirs of `service`, sorted by name: the kept ones under `<state>/runs`, then the
/// ones in flight under the daemon's `$TMPDIR`; a name in both, a run caught mid-move, is the
/// kept one.
fn run_dirs(home: &Path, service: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in [runs_root(home), live_runs_root(home)] {
        for entry in std::fs::read_dir(root.join(service))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !dirs
                .iter()
                .any(|dir| dir.file_name() == Some(&entry.file_name()))
            {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    dirs
}

/// Everything a failed wait needs to say: the requests the fake saw and refused, the run
/// dirs, the daemon's own log, and its stderr so far — where the plugin's own lines land.
fn dump(home: &Path, fake: &FakeTelegram, daemon: &StreamingDaemon) -> String {
    format!(
        "methods: {:?}\nrefused: {:?}\nrun dirs: {:?}\ndaemon.log:\n{}\ndaemon stderr:\n{}",
        fake.methods(),
        fake.invalid_requests(),
        run_dirs(home, "ops"),
        std::fs::read_to_string(daemon_log(home)).unwrap_or_default(),
        daemon.stderr_so_far()
    )
}

/// Poll `ready` to [`BUDGET`], failing with `what` and the [`dump`] when it never holds.
fn wait_for(
    home: &Path,
    fake: &FakeTelegram,
    daemon: &StreamingDaemon,
    what: &str,
    ready: impl Fn() -> bool,
) {
    let deadline = Instant::now() + BUDGET;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "{what} within {BUDGET:?}\n{}",
            dump(home, fake, daemon)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Read `path` whole, naming it when it is missing.
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Signal the daemon's graceful drain and hold it to a clean exit, and the fake to every
/// request the plugin sent being one the Bot API takes.
fn drain(daemon: StreamingDaemon, fake: &FakeTelegram) -> String {
    daemon.signal(libc::SIGINT);
    let out = daemon.reap(Duration::from_secs(10));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "the daemon drains clean ({:?}):\n{stderr}",
        out.status
    );
    assert_eq!(
        fake.invalid_requests(),
        Vec::<String>::new(),
        "requests the Bot API refuses"
    );
    stderr
}

// --- the legs ----------------------------------------------------------------------

/// The first afkd that lets a handle's field and a struct's field be the plugin's own structs
/// (AFK-2178), which the Bot API's `Update` and `Message` are made of.
const MIN_AFKD: (u64, u64, u64) = (0, 2, 869);

/// The version `afk --version` or `afkd --version` says: the first `major.minor.patch` of its
/// output.
fn afkd_version(said: &str) -> Option<(u64, u64, u64)> {
    said.split_whitespace().find_map(|word| {
        let mut parts = word.trim_start_matches('v').split('.');
        let mut next = || {
            let part = parts.next()?;
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u64>().ok()
        };
        Some((next()?, next()?, next()?))
    })
}

/// The `afk` and the `afkd` on `PATH` are both 0.2.869 or later, so the plugin's structs
/// install and validate (`afk`) and load (`afkd`) at all.
#[test]
fn afkd_is_0_2_869_or_later() {
    for (name, path) in [("afk", afk_path()), ("afkd", afkd_path())] {
        let out = Command::new(path)
            .arg("--version")
            .output()
            .unwrap_or_else(|err| panic!("run {name} --version: {err}"));
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let found = afkd_version(&said)
            .unwrap_or_else(|| panic!("`{name} --version` names no version: {said:?}"));
        assert!(
            found >= MIN_AFKD,
            "@afkd/telegram needs {name} 0.2.869 or later, found {}.{}.{} ({said:?})",
            found.0,
            found.1,
            found.2
        );
    }
}

#[test]
fn the_version_is_read_from_afkd_s_own_words() {
    assert_eq!(afkd_version("afkd 0.2.869\n"), Some((0, 2, 869)));
    assert_eq!(afkd_version("afkd v0.3.1-dev (abc)"), Some((0, 3, 1)));
    assert!(afkd_version("afkd 0.2.868").unwrap() < MIN_AFKD);
    assert_eq!(afkd_version("afkd"), None);
}

#[test]
fn install_leg_places_the_plugin_and_runs_one_message_through_it() {
    let home = TempDir::new().expect("tempdir");
    let stage_dir = TempDir::new().expect("tempdir");
    let staged = stage(stage_dir.path());
    let mut shipped = vec![
        "afkd-telegram".to_string(),
        "afkd-plugin.toml".to_string(),
        "LICENSE-MIT".to_string(),
        "LICENSE-APACHE".to_string(),
    ];
    shipped.extend(
        tree_of(&plugin_root().join("skills"))
            .into_iter()
            .filter(|path| !path.contains("__pycache__"))
            .map(|path| format!("skills/{path}")),
    );
    shipped.push("skills".to_string());
    shipped.sort();
    assert_eq!(
        tree_of(&staged),
        shipped,
        "the release holds the manifest, the binary, the skill and the licence texts, and nothing else"
    );
    install(home.path(), &staged);
    let placed = plugins_root(home.path()).join(NAME);
    assert_eq!(
        tree_of(&placed),
        tree_of(&staged),
        "what lands is exactly the release"
    );
    for exec in ["afkd-telegram", "skills/telegram/send_message.py"] {
        let mode = std::fs::metadata(placed.join(exec))
            .unwrap_or_else(|e| panic!("the install placed {exec}: {e}"))
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "{exec} is executable");
    }

    let home = home.path();
    let (fake, update) = seed();
    std::fs::write(home.join(SHOT), png()).expect("write the screenshot");
    write_config(home, &service(home, fake.base_url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    let brief = || {
        run_dirs(home, "ops")
            .into_iter()
            .map(|dir| dir.join("task/README.md"))
            .find(|task| task.metadata().is_ok_and(|meta| meta.len() > 0))
    };
    wait_for(home, &fake, &daemon, "the message's run starts", || {
        brief().is_some()
    });
    let task = read(&brief().expect("waited for"));
    for part in [
        "Telegram message 4711 in chat -1001234567890 (Drift 🚀)",
        "From: Anna Lindqvist (user 111111111)",
        "Replying to: message 4708",
        "デプロイ failed here — see the log ⬇",
        &format!("- photo ![photo.jpg](<photo.jpg>), 1280x960, 102400 bytes: {PHOTO}"),
    ] {
        assert!(
            task.contains(part),
            "task/README.md carries {part:?}:\n{task}"
        );
    }
    wait_for(home, &fake, &daemon, "the message is done", || {
        home.join(DONE).exists()
    });

    let sent = fake.calls("sendMessage");
    assert_eq!(sent.len(), 1, "one reply");
    assert_eq!(sent[0].params["text"], REPLY);
    assert_eq!(
        sent[0].params["reply_parameters"],
        json!({"message_id": MESSAGE})
    );
    let reply_id = fake.calls("editMessageText")[0].params["message_id"]
        .as_i64()
        .expect("the edit names a message");
    let shot = fake.calls("sendPhoto");
    assert_eq!(shot.len(), 1);
    assert_eq!(shot[0].files[0].bytes, png(), "the photo's exact bytes");
    assert_eq!(shot[0].files[0].filename, SHOT);
    assert_eq!(
        fake.calls("deleteMessage")[0].params["message_id"],
        reply_id,
        "the run deleted the reply it edited"
    );
    assert!(fake.message(GROUP, reply_id).is_none(), "the reply is gone");
    let actions: Vec<String> = fake
        .methods()
        .into_iter()
        .filter(|m| m != "getUpdates")
        .collect();
    assert_eq!(
        actions,
        [
            "getFile",
            "file",
            "setMessageReaction",
            "sendMessage",
            "editMessageText",
            "sendPhoto",
            "getFile",
            "file",
            "deleteMessage",
            "setMessageReaction",
        ],
        "the poll downloads the message's photo, then on_claim, the run's calls in order, then on_done"
    );
    assert_eq!(
        fake.reaction(GROUP, MESSAGE),
        ["👍"],
        "on_done's reaction replaced on_claim's"
    );
    assert!(
        fake.seen().iter().all(|s| s.token_ok),
        "every request as the bot"
    );
    assert_eq!(
        std::fs::read(home.join(FETCHED)).expect("the fetched photo"),
        png(),
        "the photo byte for byte"
    );
    // Every field verbatim — the `$` lines shell-quote what they interpolate — and the file id
    // of the largest size of the sent photo, which holds the bytes sent.
    let fields = read(&home.join(FIELDS));
    let (fields, shot_file) = fields
        .trim_end()
        .rsplit_once("\nshot ")
        .expect("the sent photo's file id");
    let (fields, _) = fields
        .rsplit_once("\nshot ")
        .expect("the sent photo's smaller size");
    assert_eq!(
        fields,
        format!(
            "id {update}\nkey telegram:{BOT_ID}/{update}\nupdate_id {update}\nmessage_id 4711\n\
             chat {GROUP}\nsender 111111111 Anna\ncaption デプロイ failed here — see the log ⬇\n\
             reply_to 4708\nreply_text what broke? 何が壊れた 🤔\n\
             photo AgACAgQAAxkBAAISZ2cvPhoto_s\nphoto AgACAgQAAxkBAAISZ2cvPhoto_m\n\
             photo {PHOTO}\nsent {reply_id} 4711"
        )
    );
    assert_eq!(
        fake.file(shot_file),
        Some(png()),
        "the sent photo's largest size is the file id Telegram gave it"
    );
    assert_eq!(
        read(&home.join(ENV)),
        format!("{TOKEN}\n{}\n{GROUP}\n4711\n", fake.base_url())
    );
    assert_eq!(read(&home.join(CLAIMED)), format!("claimed {update}\n"));
    assert_eq!(read(&home.join(DONE)), format!("done {update}\n"));
    assert_eq!(
        run_dirs(home, "ops").len(),
        1,
        "one run: the stranger's message started none"
    );
    assert!(fake.pending().is_empty(), "both messages are confirmed");

    let stderr = drain(daemon, &fake);
    assert!(
        stderr.contains(&format!(
            "skipped message update {}: its chat {ELSEWHERE} is not listed in `chats`",
            update - 1
        )),
        "the stranger's message is said skipped:\n{stderr}"
    );
    assert!(
        !stderr.contains("rm -rf"),
        "a skipped message's text is never logged:\n{stderr}"
    );
}

/// The channel the recorded channel post is in.
const CHANNEL: i64 = -1_001_500_000_001;

/// Where the updates leg's runs write the field each update arrived in, a line a run, under the
/// service's work dir.
const UPDATES_TXT: &str = "updates.txt";

/// The kinds the updates leg's service asks for, as it writes them and as Telegram does.
const ASKED: [(&str, &str); 9] = [
    ("Message", "message"),
    ("Edited_Message", "edited_message"),
    ("Channel_Post", "channel_post"),
    ("Callback_Query", "callback_query"),
    ("Message_Reaction", "message_reaction"),
    ("Poll_Answer", "poll_answer"),
    ("Chat_Member", "chat_member"),
    ("Chat_Join_Request", "chat_join_request"),
    ("Inline_Query", "inline_query"),
];

/// The updates leg's service: it asks for the nine kinds of [`ASKED`], lists the group, Anna's
/// private chat and the channel (the senders of the kinds that have no chat, Anna, among them),
/// and its run writes the field the update arrived in — `update.callback_query.data`,
/// `update.message_reaction.new_reaction`, `update.inline_query.query` — to [`UPDATES_TXT`].
/// It beats every second, and keeps every run, so the leg counts the run dirs.
fn updates_service(home: &Path, base_url: &str) -> String {
    let asked = ASKED.map(|(member, _)| member).join(", ");
    format!(
        r##"import "afkd"
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {{
  token           "{TOKEN}"
  chats           "{GROUP}", "{PRIVATE}", "{CHANNEL}"
  allowed_updates {asked}
  base_url        "{base_url}"
  every           1s
  keep_runs       Always
  work_dir        "{home}"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    sent := update.message
    if sent != nil {{
      $ echo message #{{int.to_str(sent.message_id)}} >> {UPDATES_TXT}
    }}
    edited := update.edited_message
    if edited != nil {{
      $ echo edited_message #{{edited.text ?? ""}} >> {UPDATES_TXT}
    }}
    post := update.channel_post
    if post != nil {{
      $ echo channel_post #{{post.text ?? ""}} >> {UPDATES_TXT}
    }}
    pressed := update.callback_query
    if pressed != nil {{
      $ echo callback_query #{{pressed.data ?? ""}} >> {UPDATES_TXT}
    }}
    reacted := update.message_reaction
    if reacted != nil {{
      for item in reacted.new_reaction {{
        $ echo message_reaction #{{item.emoji ?? ""}} >> {UPDATES_TXT}
      }}
    }}
    voted := update.poll_answer
    if voted != nil {{
      for choice in voted.option_ids {{
        $ echo poll_answer #{{int.to_str(choice)}} >> {UPDATES_TXT}
      }}
    }}
    changed := update.chat_member
    if changed != nil {{
      $ echo chat_member #{{int.to_str(changed.date)}} >> {UPDATES_TXT}
    }}
    requested := update.chat_join_request
    if requested != nil {{
      $ echo chat_join_request #{{requested.bio ?? ""}} >> {UPDATES_TXT}
    }}
    inline := update.inline_query
    if inline != nil {{
      $ echo inline_query #{{inline.query}} >> {UPDATES_TXT}
    }}
  }}
}}
"##,
        home = home.display()
    )
}

/// Each of the nine kinds a service asks for starts one run on a real daemon, whose run reads
/// the field the update arrived in; the kinds it does not ask for are never asked of Telegram
/// and start nothing; and an update from a chat or a sender the service does not list, a
/// reaction and an inline query, starts no run and is said skipped.
#[test]
fn updates_leg_every_kind_asked_for_starts_one_run_that_reads_its_field() {
    let home = installed();
    let home = home.path();
    let fake = FakeTelegram::start();
    // The two that are not listed come first, so the beat that hands the first run over has
    // skipped them.
    let mut reaction = recorded_update("message_reaction");
    reaction["chat"] = json!({"id": ELSEWHERE, "title": "Elsewhere", "type": "supergroup"});
    let reacted = fake.deliver_update("message_reaction", reaction);
    let mut query = recorded_update("inline_query");
    query["from"] = json!({"id": 333333333, "is_bot": false, "first_name": "Stranger"});
    let queried = fake.deliver_update("inline_query", query);
    for (_, kind) in ASKED {
        let object = match kind {
            "message" => recorded(PRIVATE, 513),
            kind => recorded_update(kind),
        };
        fake.deliver_update(kind, object);
    }
    // And two kinds the service does not ask for, which the fake never hands it.
    fake.deliver_update("poll", recorded_update("poll"));
    fake.deliver_update("shipping_query", recorded_update("shipping_query"));
    write_config(home, &updates_service(home, fake.base_url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    let lines =
        || std::fs::read_to_string(home.join(UPDATES_TXT)).map_or(0, |text| text.lines().count());
    wait_for(home, &fake, &daemon, "each of the nine kinds runs", || {
        lines() >= ASKED.len()
    });
    // Two more beats, which hand nothing over.
    std::thread::sleep(Duration::from_millis(2500));
    let mut written: Vec<String> = read(&home.join(UPDATES_TXT))
        .lines()
        .map(str::to_string)
        .collect();
    written.sort();
    let mut want = vec![
        "message 513".to_string(),
        "edited_message デプロイ failed here — see the log ⬇ (fixed the link)".to_string(),
        "channel_post v0.8.0 is out".to_string(),
        "callback_query deploy:yes".to_string(),
        "message_reaction 👍".to_string(),
        "poll_answer 1".to_string(),
        "chat_member 1794218820".to_string(),
        "chat_join_request SRE, night shift".to_string(),
        "inline_query deploy status".to_string(),
    ];
    want.sort();
    assert_eq!(
        written,
        want,
        "one run of each kind read its field\n{}",
        dump(home, &fake, &daemon)
    );
    assert_eq!(
        run_dirs(home, "ops").len(),
        ASKED.len(),
        "one run each, and none for the unlisted chat, the unlisted sender or the kinds not asked for"
    );

    // Only the kinds asked for were asked of Telegram.
    let kinds: Vec<String> = ASKED.iter().map(|(_, kind)| kind.to_string()).collect();
    let asked = fake.asked_updates();
    assert!(!asked.is_empty());
    for words in &asked {
        assert_eq!(words, &kinds);
        assert!(!words.iter().any(|w| w == "poll" || w == "shipping_query"));
    }

    let stderr = drain(daemon, &fake);
    for line in [
        format!("skipped message_reaction update {reacted}: its chat {ELSEWHERE} is not listed in `chats`"),
        format!("skipped inline_query update {queried}: its sender 333333333 is not listed in `chats`"),
    ] {
        assert!(stderr.contains(&line), "{line}:\n{stderr}");
    }
}

/// The PDF the document of the files leg's message carries, and its file id.
const REPORT: &str = "BQACAgQAAxkBAAISbmcvReport";

/// What the files leg's run writes its findings to, under the service's work dir: a line for
/// each file it compared with the seeded bytes and for each link it looked for in the README.
const CHECKS: &str = "checks.txt";

/// Where the files leg's run lists what `task/` holds, under the service's work dir.
const LISTING: &str = "listing.txt";

/// The image the files leg seeds: a PNG's signature, a NUL, a CR LF, bytes that are no UTF-8
/// and a `--` run — nothing a text transport would hand back whole.
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\xff\xfe--afkd--\r\n\x00end";

/// The PDF the files leg seeds: its header, a binary comment line and a NUL.
const PDF: &[u8] = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\r\n\0trailer\n%%EOF";

/// The files leg's service: a run that compares `task/photo.jpg` and `task/report.pdf` with
/// the bytes seeded under `expected`, looks for the two relative links in `task/README.md`,
/// and lists `task/`, each into the work dir. A finding is written and never fails the run, so
/// the leg reads every one and names what differs. `on_done` marks the unit finished.
fn files_service(home: &Path, expected: &Path, base_url: &str) -> String {
    format!(
        r#"import "afkd"
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {{
  token     "{TOKEN}"
  chats     "{GROUP}", "{PRIVATE}"
  base_url  "{base_url}"
  work_dir  "{home}"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    m := update.message
    if m != nil {{
      earlier := m.reply_to_message
      if earlier != nil {{
        $ echo #{{int.to_str(m.chat.id)}} #{{earlier.text ?? ""}} > {UPDATE_TXT}
      }}
    }}
    $ for f in photo.jpg report.pdf; do if cmp -s "$AFKD_SCRATCH_DIR/task/$f" "{expected}/$f"; then echo "$f identical" >> {CHECKS}; else echo "$f differs" >> {CHECKS}; fi; done
    $ if grep -qF '![photo.jpg](<photo.jpg>)' "$AFKD_SCRATCH_DIR/task/README.md"; then echo readme-image >> {CHECKS}; else echo readme-image-missing >> {CHECKS}; fi
    $ if grep -qF '[report.pdf](<report.pdf>)' "$AFKD_SCRATCH_DIR/task/README.md"; then echo readme-pdf >> {CHECKS}; else echo readme-pdf-missing >> {CHECKS}; fi
    $ ls -A "$AFKD_SCRATCH_DIR/task" | LC_ALL=C sort >> {LISTING}
  }}

  on_done proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome) {{
    $ echo done >> {DONE}
  }}
}}
"#,
        home = home.display(),
        expected = expected.display()
    )
}

/// Everything held in any `task-files` folder under `root`, the plugin's own state directory
/// among it: the paths of the entries inside. A folder that vanishes mid-walk is read as empty,
/// since the daemon is still moving things under `root`.
fn held_in_task_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, inside: bool, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if inside {
                out.push(path.clone());
            }
            if path.is_dir() {
                let named = path.file_name().is_some_and(|name| name == "task-files");
                walk(&path, inside || named, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, false, &mut out);
    out
}

/// A group message carrying a photo and a `report.pdf` document: the recorded message 4711,
/// with the document added.
fn photo_and_pdf() -> serde_json::Value {
    let mut message = recorded(GROUP, MESSAGE);
    message["document"] = json!({"file_name": "report.pdf", "mime_type": "application/pdf",
                                 "file_id": REPORT, "file_unique_id": "AgADpdf",
                                 "file_size": PDF.len()});
    message
}

/// A claimed message carrying an image and a PDF runs, on a real daemon, with both in `task/`
/// byte for byte what was seeded, and `README.md` linking each by relative path — the photo
/// embedded; once the message is done the plugin's folder of the unit's files is gone, no temp
/// file was left in `task/`, and the daemon drains clean.
#[test]
fn files_leg_a_claimed_message_runs_with_the_image_and_pdf_it_carries_in_task() {
    let home = installed();
    let home = home.path();
    let fake = FakeTelegram::start();
    fake.seed_file(PHOTO, IMAGE);
    fake.seed_file(REPORT, PDF);
    fake.deliver(photo_and_pdf());
    let expected = home.join("expected");
    std::fs::create_dir_all(&expected).expect("mk the expected dir");
    std::fs::write(expected.join("photo.jpg"), IMAGE).expect("write the seeded image");
    std::fs::write(expected.join("report.pdf"), PDF).expect("write the seeded pdf");
    write_config(home, &files_service(home, &expected, fake.base_url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    wait_for(home, &fake, &daemon, "the message is run and done", || {
        home.join(DONE).exists()
    });
    assert_eq!(
        read(&home.join(CHECKS)),
        "photo.jpg identical\nreport.pdf identical\nreadme-image\nreadme-pdf\n",
        "{}",
        dump(home, &fake, &daemon)
    );
    assert_eq!(
        read(&home.join(UPDATE_TXT)),
        update_txt(),
        "the run read update.message.chat.id and update.message.reply_to_message.text"
    );
    let listing = read(&home.join(LISTING));
    let held: Vec<&str> = listing.lines().collect();
    for name in ["README.md", "photo.jpg", "report.pdf"] {
        assert!(held.contains(&name), "task/ holds {name}: {held:?}");
    }
    assert!(
        held.iter().all(|name| !name.starts_with('.')),
        "no temp file is left in task/: {held:?}"
    );
    wait_for(
        home,
        &fake,
        &daemon,
        "the plugin's folder of the unit's files is deleted",
        || held_in_task_files(&state_dir(home)).is_empty(),
    );
    assert_eq!(
        fake.calls("getFile").len(),
        2,
        "each file was fetched once, and no more"
    );
    drain(daemon, &fake);
}

/// The per-call leg's service: an interval service, run by hand, that sends a text and edits
/// the message it got back, writing its id once both landed.
fn nightly(home: &Path, base_url: &str) -> String {
    format!(
        r#"import "afkd"
import "std:int"
import "svc:interval"
import "@afkd/telegram"

BOT :: telegram.Bot{{ token: "{TOKEN}", base_url: "{base_url}" }}

nightly :: service(interval) {{
  every    24h
  work_dir "{home}"

  on_run proc(run: afkd.Run) {{
    match telegram.send_chat_action(BOT, chat_id="{GROUP}", action="typing") {{
      Ok() => {{ }}
      Err(e) => fail("telegram.send_chat_action: #{{e.message}}")
    }}
    match telegram.send_message(BOT, chat_id="{GROUP}", text="nightly build — ビルド started") {{
      Ok(sent) => {{
        match telegram.edit_message_text(BOT, chat_id="{GROUP}", message_id=sent.message_id, text="nightly build — ビルド done ✓") {{
          Ok(_) => {{ }}
          Err(e) => fail("telegram.edit_message_text: #{{e.message}}")
        }}
        $ echo #{{int.to_str(sent.message_id)}} #{{int.to_str(sent.chat.id)}} > sent.txt
      }}
      Err(e) => fail("telegram.send_message: #{{e.message}}")
    }}
  }}
}}
"#,
        home = home.display()
    )
}

/// A service of another kind calls the plugin as the `telegram.Bot` it writes, with no
/// settings file: its send gives back the message, whose id its edit takes.
#[test]
fn per_call_leg_an_interval_service_sends_and_edits_as_the_bot_it_passes() {
    let home = installed();
    let home = home.path();
    let fake = FakeTelegram::start();
    write_config(home, &nightly(home, fake.base_url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    let deadline = Instant::now() + BUDGET;
    loop {
        let out = run_subcommand_args(home, &["run", "nightly"]);
        if out.status.success() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "`afk run nightly` within {BUDGET:?}: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            dump(home, &fake, &daemon)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_for(home, &fake, &daemon, "the run sent and edited", || {
        home.join("sent.txt").exists()
    });
    let typing = fake.calls("sendChatAction");
    assert_eq!(typing.len(), 1, "the run said it was typing once");
    assert_eq!(typing[0].params["action"], "typing");
    assert_eq!(typing[0].params["chat_id"], GROUP.to_string());
    let sent = fake.calls("sendMessage");
    assert_eq!(sent.len(), 1);
    let id = fake.calls("editMessageText")[0].params["message_id"]
        .as_i64()
        .expect("the edit names a message");
    assert_eq!(read(&home.join("sent.txt")), format!("{id} {GROUP}\n"));
    assert_eq!(
        fake.message(GROUP, id).expect("the message")["text"],
        "nightly build — ビルド done ✓",
        "the edit took the message the send gave back"
    );
    assert!(
        fake.seen().iter().all(|s| s.token_ok),
        "every request as the bot the config wrote"
    );
    drain(daemon, &fake);
}

/// The text of the answer the keyboard leg's run gives the pressed button.
const ANSWER: &str = "デプロイ queued — see the log";

/// The keyboard leg's service: it asks for `Message` and `Callback_Query`. Its run replies to a
/// message with a keyboard of two rows — two callback buttons, then one that opens a URL — and
/// writes the id of the reply to `sent.txt`; given a pressed button, it answers the query with
/// an alert and takes the keyboard off the message the button was on. Every action is checked for
/// its error.
fn keyboard_service(home: &Path, base_url: &str) -> String {
    format!(
        r##"import "afkd"
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {{
  token           "{TOKEN}"
  chats           "{GROUP}", "{PRIVATE}"
  allowed_updates Message, Callback_Query
  base_url        "{base_url}"
  every           1s
  keep_runs       Always
  work_dir        "{home}"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    message := update.message
    if message != nil {{
      match telegram.send_message(
        bot,
        chat_id="#{{int.to_str(message.chat.id)}}",
        text="Deploy to staging? — デプロイ",
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [
            [
              telegram.InlineKeyboardButton{{ text: "Yes", callback_data: "deploy:yes" }},
              telegram.InlineKeyboardButton{{ text: "No", callback_data: "deploy:no" }},
            ],
            [ telegram.InlineKeyboardButton{{ text: "Log", url: "https://example.com/log" }} ],
          ],
        }},
      ) {{
        Ok(sent) => {{
          $ echo #{{int.to_str(sent.message_id)}} > sent.txt
        }}
        Err(e) => fail("telegram.send_message: #{{e.message}}")
      }}
    }}
    pressed := update.callback_query
    if pressed != nil {{
      match telegram.answer_callback_query(bot, callback_query_id=pressed.id, text="{ANSWER}", show_alert=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_callback_query: #{{e.message}}")
      }}
      held := pressed.message
      if held != nil {{
        match telegram.edit_message_reply_markup(bot, chat_id="#{{int.to_str(held.chat.id)}}", message_id=held.message_id) {{
          Ok(_) => {{ }}
          Err(e) => fail("telegram.edit_message_reply_markup: #{{e.message}}")
        }}
      }}
    }}
  }}
}}
"##,
        home = home.display()
    )
}

/// A reply with a two-row inline keyboard is pressed on a real daemon: the press starts a run
/// that answers the query by its id, with an alert, and takes the keyboard off the message.
#[test]
fn keyboard_leg_a_two_row_keyboard_is_pressed_and_answered_on_a_real_daemon() {
    let home = installed();
    let home = home.path();
    let fake = FakeTelegram::start();
    fake.deliver(recorded(GROUP, MESSAGE));
    write_config(home, &keyboard_service(home, fake.base_url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    wait_for(
        home,
        &fake,
        &daemon,
        "the run replied with a keyboard",
        || home.join("sent.txt").exists(),
    );
    let sent: i64 = read(&home.join("sent.txt"))
        .trim()
        .parse()
        .expect("the reply's id");
    let keyboard = fake.message(GROUP, sent).expect("the reply is held")["reply_markup"]
        ["inline_keyboard"]
        .clone();
    assert_eq!(
        keyboard,
        json!([
            [
                {"text": "Yes", "callback_data": "deploy:yes"},
                {"text": "No", "callback_data": "deploy:no"},
            ],
            [{"text": "Log", "url": "https://example.com/log"}],
        ]),
        "the reply carries both rows"
    );

    let query = fake.press(GROUP, sent, PRIVATE, "deploy:yes");
    wait_for(home, &fake, &daemon, "the run answered the query", || {
        fake.callback_answer(&query).is_some()
    });
    let answer = fake.callback_answer(&query).expect("the answer");
    assert_eq!(answer["text"], ANSWER);
    assert_eq!(answer["show_alert"], true);
    wait_for(
        home,
        &fake,
        &daemon,
        "the run took the keyboard off",
        || {
            fake.message(GROUP, sent)
                .is_some_and(|m| m["reply_markup"].is_null())
        },
    );
    assert_eq!(fake.calls("answerCallbackQuery").len(), 1);
    assert_eq!(fake.calls("editMessageReplyMarkup").len(), 1);
    assert_eq!(
        run_dirs(home, "ops").len(),
        2,
        "one run for the message and one for the press"
    );
    drain(daemon, &fake);
}

/// A config that writes every setting the kind declares and afkd's own claim keys, whose
/// four slots call every action with every named parameter, each checked for its error,
/// validates: afkd types every call, and every returning action's result, against the
/// manifest.
#[test]
fn every_setting_and_action_validates() {
    let home = installed();
    write_config(
        home.path(),
        &format!(
            r##"import "afkd"
import "std:duration"
import "std:int"
import "std:str"
import "@afkd/telegram"

BOT :: telegram.Bot{{ token: "{TOKEN}", base_url: "https://api.telegram.org" }}

ops :: service(telegram) {{
  token        "{TOKEN}"
  chats        "-1001234567890", "111111111", "@ops_channel"
  allowed_updates Message, Edited_Message, Channel_Post, Callback_Query, Message_Reaction, Poll_Answer, Chat_Member, Chat_Join_Request, Inline_Query, Shipping_Query, Pre_Checkout_Query
  base_url     "https://api.telegram.org"
  every        5s
  max_attempts 2
  work_dir     "/srv/acme/widgets"

  on_claim proc(bot: telegram.Bot, update: telegram.Update) {{
    message := update.message
    if message != nil {{
      match telegram.set_message_reaction(
        BOT,
        chat_id="#{{int.to_str(message.chat.id)}}",
        message_id=message.message_id,
        reaction=[ telegram.ReactionType{{ type: Emoji, emoji: "👀" }} ],
        is_big=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_message_reaction: #{{e.message}}")
      }}
    }}
  }}

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    message := update.message
    if message != nil {{
      chat := "#{{int.to_str(message.chat.id)}}"
      earlier := message.reply_to_message
      if earlier != nil {{
        $ echo #{{update.id}} #{{update.key}} #{{chat}} #{{int.to_str(message.message_id)}} #{{earlier.text ?? ""}}
      }}
      photos := message.photo
      if photos != nil {{
        for size in photos {{
          match telegram.get_file(BOT, file_id=size.file_id) {{
            Ok(info) => {{
              path := info.file_path
              if path != nil {{
                match telegram.download_file(BOT, path, "/srv/acme/widgets/#{{size.file_id}} 監視.bin") {{
                  Ok() => {{ }}
                  Err(e) => fail("telegram.download_file: #{{e.message}}")
                }}
              }}
            }}
            Err(e) => fail("telegram.get_file: #{{e.message}}")
          }}
        }}
      }}
      match telegram.send_message(
        BOT,
        chat_id=chat,
        text="*done* — 完了",
        business_connection_id="bc-1",
        message_thread_id=7,
        parse_mode=Markdown_V2,
        entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        link_preview_options=telegram.LinkPreviewOptions{{ is_disabled: true }},
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(sent) => {{
          match telegram.edit_message_text(
            BOT,
            chat_id=chat,
            message_id=sent.message_id,
            text="done — edited",
            parse_mode=Html,
            entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
            link_preview_options=telegram.LinkPreviewOptions{{ is_disabled: true }},
            reply_markup=telegram.InlineKeyboardMarkup{{
              inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Log", url: "https://example.com/log" }} ] ],
            }},
          ) {{
            Ok(_) => {{ }}
            Err(e) => fail("telegram.edit_message_text: #{{e.message}}")
          }}
          match telegram.delete_message(BOT, chat_id=chat, message_id=sent.message_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.delete_message: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.send_message: #{{e.message}}")
      }}
      match telegram.send_document(
        BOT,
        chat_id="@ops_channel",
        document="/srv/acme/widgets/report — 報告.pdf",
        thumbnail="/srv/acme/widgets/thumb.jpg",
        caption="監視 ✓",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Italic, offset: 0, length: 2 }} ],
        disable_content_type_detection=true,
        disable_notification=true,
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_document: #{{e.message}}")
      }}
      match telegram.send_photo(
        BOT,
        chat_id=chat,
        photo="AgACAgQAAxkBAAISZ2cvPhoto_x",
        caption="監視 ✓",
        show_caption_above_media=true,
        has_spoiler=true,
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_photo: #{{e.message}}")
      }}
      match telegram.send_video(
        BOT,
        chat_id=chat,
        video="https://example.com/out.mp4",
        duration=12,
        width=640,
        height=360,
        cover="/srv/acme/widgets/cover.png",
        start_timestamp=3,
        supports_streaming=true,
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_video: #{{e.message}}")
      }}
      match telegram.send_audio(
        BOT,
        chat_id=chat,
        audio="/srv/acme/widgets/out.mp3",
        duration=61,
        performer="afkd",
        title="nightly",
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_audio: #{{e.message}}")
      }}
      match telegram.send_voice(BOT, chat_id=chat, voice="/srv/acme/widgets/out.ogg", duration=5) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_voice: #{{e.message}}")
      }}
      match telegram.forward_message(
        BOT,
        chat_id=chat,
        from_chat_id="-1001234567890",
        message_id=message.message_id,
        message_thread_id=7,
        direct_messages_topic_id=9,
        video_start_timestamp=3,
        disable_notification=true,
        protect_content=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.forward_message: #{{e.message}}")
      }}
      match telegram.forward_messages(
        BOT,
        chat_id=chat,
        from_chat_id="-1001234567890",
        message_ids=[ message.message_id, 4712 ],
        message_thread_id=7,
        direct_messages_topic_id=9,
        disable_notification=true,
        protect_content=false,
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.forward_messages: #{{e.message}}")
      }}
      match telegram.copy_message(
        BOT,
        chat_id=chat,
        from_chat_id="-1001234567890",
        message_id=message.message_id,
        message_thread_id=7,
        direct_messages_topic_id=9,
        video_start_timestamp=3,
        caption="copied — コピー",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        show_caption_above_media=true,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(copied) => {{
          $ echo #{{int.to_str(copied.message_id)}}
        }}
        Err(e) => fail("telegram.copy_message: #{{e.message}}")
      }}
      match telegram.copy_messages(
        BOT,
        chat_id=chat,
        from_chat_id="-1001234567890",
        message_ids=[ message.message_id, 4712 ],
        message_thread_id=7,
        direct_messages_topic_id=9,
        disable_notification=true,
        protect_content=false,
        remove_caption=true,
      ) {{
        Ok(copies) => {{
          for copied in copies {{
            $ echo #{{int.to_str(copied.message_id)}}
          }}
        }}
        Err(e) => fail("telegram.copy_messages: #{{e.message}}")
      }}
      match telegram.send_live_photo(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        live_photo="/srv/acme/widgets/moment.mp4",
        photo="/srv/acme/widgets/moment.jpg",
        caption="監視 ✓",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Italic, offset: 0, length: 2 }} ],
        show_caption_above_media=true,
        has_spoiler=true,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_live_photo: #{{e.message}}")
      }}
      match telegram.send_animation(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        animation="/srv/acme/widgets/loop.mp4",
        duration=3,
        width=480,
        height=270,
        thumbnail="/srv/acme/widgets/thumb.jpg",
        caption="the loop",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
        show_caption_above_media=true,
        has_spoiler=true,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_animation: #{{e.message}}")
      }}
      match telegram.send_video_note(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        video_note="/srv/acme/widgets/note.mp4",
        duration=5,
        length=240,
        thumbnail="/srv/acme/widgets/thumb.jpg",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_video_note: #{{e.message}}")
      }}
      match telegram.send_widget(
        BOT,
        chat_id=chat,
        message_thread_id=7,
        html="<p>deploys</p>",
        width=320,
        height=200,
        public_data="{{}}",
        chat_data="{{}}",
        caption="the widget",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
        show_caption_above_media=true,
        allow_queries=true,
        is_shared=true,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(widget) => {{
          match telegram.send_shared_widget(
            BOT,
            chat_id=chat,
            message_thread_id=7,
            widget_id="shw-1",
            chat_data="{{}}",
            caption="again",
            parse_mode=Html,
            caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
            show_caption_above_media=false,
            disable_notification=true,
            protect_content=false,
            allow_paid_broadcast=false,
            message_effect_id="5104841245755180586",
            reply_parameters=telegram.ReplyParameters{{ message_id: widget.message_id }},
            reply_markup=telegram.ReplyMarkup{{
              inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
            }},
          ) {{
            Ok(_) => {{ }}
            Err(e) => fail("telegram.send_shared_widget: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.send_widget: #{{e.message}}")
      }}
      match telegram.send_paid_media(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        star_count=5,
        media=[
          telegram.InputPaidMedia{{ type: Photo, media: "/srv/acme/widgets/shot.png" }},
          telegram.InputPaidMedia{{
            type: Video,
            media: "BAACAgQAAxkBAAISbmcvRun",
            thumbnail: "/srv/acme/widgets/thumb.jpg",
            cover: "AgACAgQAAxkBAAISZ2cvPhoto_x",
            start_timestamp: 2,
            width: 640,
            height: 360,
            duration: 4,
            supports_streaming: true,
          }},
        ],
        payload="order-7",
        caption="paid ✓",
        parse_mode=Html,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        show_caption_above_media=true,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_paid_media: #{{e.message}}")
      }}
      match telegram.send_media_group(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        media=[
          telegram.SendMediaGroupMedia{{
            type: Photo,
            media: "/srv/acme/widgets/shot.png",
            caption: "監視 ✓",
            parse_mode: Html,
            caption_entities: [ telegram.MessageEntity{{ type: Italic, offset: 0, length: 2 }} ],
            show_caption_above_media: true,
            has_spoiler: true,
          }},
          telegram.SendMediaGroupMedia{{
            type: Video,
            media: "BAACAgQAAxkBAAISbmcvRun",
            thumbnail: "/srv/acme/widgets/thumb.jpg",
            cover: "AgACAgQAAxkBAAISZ2cvPhoto_x",
            start_timestamp: 2,
            width: 640,
            height: 360,
            duration: 4,
            supports_streaming: true,
          }},
        ],
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
      ) {{
        Ok(group) => {{
          for sent in group {{
            $ echo #{{int.to_str(sent.message_id)}}
          }}
        }}
        Err(e) => fail("telegram.send_media_group: #{{e.message}}")
      }}
      match telegram.send_location(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        latitude=59.3293,
        longitude=18.0686,
        horizontal_accuracy=12.5,
        live_period=900,
        heading=90,
        proximity_alert_radius=50,
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_location: #{{e.message}}")
      }}
      match telegram.send_venue(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        latitude=59.3275,
        longitude=18.0541,
        title="Stadshuset",
        address="Hantverkargatan 1",
        foursquare_id="4adcda7af964a520a62c21e3",
        foursquare_type="arts_entertainment/default",
        google_place_id="ChIJ",
        google_place_type="town_hall",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_venue: #{{e.message}}")
      }}
      match telegram.send_contact(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        phone_number="+46701234567",
        first_name="Anna",
        last_name="Lindqvist",
        vcard="BEGIN:VCARD",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_contact: #{{e.message}}")
      }}
      match telegram.send_poll(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        question="Ship it? 🚀",
        question_parse_mode=Html,
        question_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        options=[
          telegram.InputPollOption{{
            text: "yes",
            text_parse_mode: Html,
            text_entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
            media: telegram.InputPollOptionMedia{{ type: Photo, media: "/srv/acme/widgets/yes.png" }},
          }},
          telegram.InputPollOption{{ text: "no" }},
        ],
        is_anonymous=false,
        type=Quiz,
        allows_multiple_answers=false,
        allows_revoting=true,
        shuffle_options=true,
        allow_adding_options=false,
        hide_results_until_closes=true,
        members_only=true,
        country_codes=[ "SE", "NO" ],
        correct_option_ids=[ 0 ],
        explanation="because",
        explanation_parse_mode=Html,
        explanation_entities=[ telegram.MessageEntity{{ type: Italic, offset: 0, length: 3 }} ],
        explanation_media=telegram.InputPollMedia{{ type: Photo, media: "/srv/acme/widgets/why.png" }},
        open_period=60,
        close_date=1794300000,
        is_closed=false,
        description="a quiz",
        description_parse_mode=Html,
        description_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 1 }} ],
        media=telegram.InputPollMedia{{ type: Photo, media: "/srv/acme/widgets/poll.png" }},
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_poll: #{{e.message}}")
      }}
      match telegram.send_checklist(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        checklist=telegram.InputChecklist{{
          title: "Release",
          parse_mode: Html,
          title_entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
          tasks: [
            telegram.InputChecklistTask{{ id: 1, text: "tag", parse_mode: Html }},
            telegram.InputChecklistTask{{
              id: 2,
              text: "push",
              text_entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 2 }} ],
            }},
          ],
          others_can_add_tasks: true,
          others_can_mark_tasks_as_done: false,
        }},
        disable_notification=true,
        protect_content=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_checklist: #{{e.message}}")
      }}
      match telegram.send_dice(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        emoji="🎯",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_dice: #{{e.message}}")
      }}
      match telegram.send_message_draft(
        BOT,
        chat_id=message.chat.id,
        message_thread_id=7,
        draft_id=11,
        text="thinking … 考え中",
        parse_mode=Html,
        entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        can_stop=true,
        keep_on_stop=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_message_draft: #{{e.message}}")
      }}
      match telegram.send_chat_action(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        action="upload_photo",
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_chat_action: #{{e.message}}")
      }}
      match telegram.get_user_profile_photos(BOT, user_id=111111111, offset=1, limit=2) {{
        Ok(found) => {{
          $ echo #{{int.to_str(found.total_count)}}
        }}
        Err(e) => fail("telegram.get_user_profile_photos: #{{e.message}}")
      }}
      match telegram.get_user_profile_audios(BOT, user_id=111111111, offset=0, limit=5) {{
        Ok(found) => {{
          $ echo #{{int.to_str(found.total_count)}}
        }}
        Err(e) => fail("telegram.get_user_profile_audios: #{{e.message}}")
      }}
      match telegram.set_user_emoji_status(
        BOT,
        user_id=111111111,
        emoji_status_custom_emoji_id="5368324170671202286",
        emoji_status_expiration_date=1794300000,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_user_emoji_status: #{{e.message}}")
      }}
      match telegram.edit_message_caption(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        caption="*edited* — 編集",
        parse_mode=Markdown_V2,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
        show_caption_above_media=true,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.edit_message_caption: #{{e.message}}")
      }}
      match telegram.edit_message_caption(BOT, inline_message_id="AgAAAFgqBwDu7PQ", caption="inline") {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.edit_message_caption: #{{e.message}}")
      }}
      match telegram.edit_message_media(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        media=telegram.InputMedia{{
          type: Video,
          media: "/srv/acme/widgets/new.mp4",
          thumbnail: "/srv/acme/widgets/thumb.jpg",
          cover: "AgACAgQAAxkBAAISZ2cvPhoto_x",
          start_timestamp: 2,
          width: 640,
          height: 360,
          duration: 4,
          supports_streaming: true,
          caption: "new — ny",
          parse_mode: Html,
          caption_entities: [ telegram.MessageEntity{{ type: Italic, offset: 0, length: 3 }} ],
          show_caption_above_media: true,
          has_spoiler: true,
        }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.edit_message_media: #{{e.message}}")
      }}
      match telegram.edit_message_live_location(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        latitude=59.3275,
        longitude=18.0541,
        live_period=1800,
        horizontal_accuracy=12.5,
        heading=90,
        proximity_alert_radius=50,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Stop", callback_data: "stop" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.edit_message_live_location: #{{e.message}}")
      }}
      match telegram.stop_message_live_location(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Again", callback_data: "again" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.stop_message_live_location: #{{e.message}}")
      }}
      match telegram.edit_message_checklist(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        checklist=telegram.InputChecklist{{
          title: "Release 2",
          parse_mode: Html,
          title_entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
          tasks: [
            telegram.InputChecklistTask{{ id: 1, text: "tag", parse_mode: Html }},
            telegram.InputChecklistTask{{
              id: 2,
              text: "push",
              text_entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 2 }} ],
            }},
          ],
          others_can_add_tasks: true,
          others_can_mark_tasks_as_done: false,
        }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(edited) => {{
          $ echo #{{int.to_str(edited.message_id)}}
        }}
        Err(e) => fail("telegram.edit_message_checklist: #{{e.message}}")
      }}
      match telegram.edit_message_widget_data(
        BOT,
        chat_id=chat,
        message_id=message.message_id,
        public_data="{{}}",
        chat_data="{{}}",
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_message_widget_data: #{{e.message}}")
      }}
      match telegram.edit_shared_widget_data(BOT, widget_id="shw-1", public_data="{{}}", cache_time=60) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_shared_widget_data: #{{e.message}}")
      }}
      match telegram.edit_message_reply_markup(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Done", callback_data: "done" }} ] ],
        }},
      ) {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.edit_message_reply_markup: #{{e.message}}")
      }}
      match telegram.stop_poll(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_id=message.message_id,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Results", callback_data: "results" }} ] ],
        }},
      ) {{
        Ok(poll) => {{
          $ echo #{{poll.id}} #{{poll.question}}
        }}
        Err(e) => fail("telegram.stop_poll: #{{e.message}}")
      }}
      match telegram.edit_ephemeral_message_text(
        BOT,
        chat_id=chat,
        receiver_user_id=111111111,
        ephemeral_message_id=1,
        text="*edited* for Anna",
        parse_mode=Markdown_V2,
        entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
        link_preview_options=telegram.LinkPreviewOptions{{ is_disabled: true }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Ok", callback_data: "ok" }} ] ],
        }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_ephemeral_message_text: #{{e.message}}")
      }}
      match telegram.edit_ephemeral_message_media(
        BOT,
        chat_id=chat,
        receiver_user_id=111111111,
        ephemeral_message_id=1,
        media=telegram.InputMedia{{ type: Photo, media: "/srv/acme/widgets/new.png", caption: "a new picture" }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Ok", callback_data: "ok" }} ] ],
        }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_ephemeral_message_media: #{{e.message}}")
      }}
      match telegram.edit_ephemeral_message_caption(
        BOT,
        chat_id=chat,
        receiver_user_id=111111111,
        ephemeral_message_id=1,
        caption="*the dashboard*, now",
        parse_mode=Markdown_V2,
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
        show_caption_above_media=true,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Ok", callback_data: "ok" }} ] ],
        }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_ephemeral_message_caption: #{{e.message}}")
      }}
      match telegram.edit_ephemeral_message_reply_markup(
        BOT,
        chat_id=chat,
        receiver_user_id=111111111,
        ephemeral_message_id=1,
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Later", callback_data: "later" }} ] ],
        }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_ephemeral_message_reply_markup: #{{e.message}}")
      }}
      match telegram.approve_suggested_post(BOT, chat_id=message.chat.id, message_id=message.message_id, send_date=1794300000) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.approve_suggested_post: #{{e.message}}")
      }}
      match telegram.decline_suggested_post(BOT, chat_id=message.chat.id, message_id=message.message_id, comment="not this week") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.decline_suggested_post: #{{e.message}}")
      }}
      match telegram.delete_messages(BOT, chat_id=chat, message_ids=[ message.message_id, 4712 ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_messages: #{{e.message}}")
      }}
      match telegram.delete_ephemeral_message(BOT, chat_id=chat, receiver_user_id=111111111, ephemeral_message_id=1) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_ephemeral_message: #{{e.message}}")
      }}
      match telegram.delete_message_reaction(BOT, chat_id=chat, message_id=message.message_id, user_id=111111111, actor_chat_id=message.chat.id) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_message_reaction: #{{e.message}}")
      }}
      match telegram.delete_all_message_reactions(BOT, chat_id=chat, user_id=111111111, actor_chat_id=message.chat.id) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_all_message_reactions: #{{e.message}}")
      }}
      match telegram.answer_callback_query(
        BOT,
        callback_query_id="4382918347561029384",
        text="Deploying …",
        show_alert=true,
        url="https://t.me/afkd_drift_bot?start=deploy",
        cache_time=30,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_callback_query: #{{e.message}}")
      }}
      match telegram.answer_widget_query(BOT, widget_query_id="wq-1", data="{{}}") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_widget_query: #{{e.message}}")
      }}
      match telegram.answer_guest_query(
        BOT,
        guest_query_id="gq-77",
        result=telegram.InlineQueryResult{{
          type: Article,
          id: "r-1",
          title: "Deployed",
          description: "all green",
          input_message_content: telegram.InputMessageContent{{
            message_text: "*deployed*",
            parse_mode: Markdown_V2,
            entities: [ telegram.MessageEntity{{ type: Bold, offset: 0, length: 3 }} ],
            link_preview_options: telegram.LinkPreviewOptions{{ is_disabled: true }},
          }},
          reply_markup: telegram.InlineKeyboardMarkup{{
            inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Log", url: "https://example.com/log" }} ] ],
          }},
        }},
      ) {{
        Ok(answered) => {{
          $ echo #{{answered.inline_message_id}}
        }}
        Err(e) => fail("telegram.answer_guest_query: #{{e.message}}")
      }}
      match telegram.ban_chat_member(BOT, chat_id=chat, user_id=111111111, until_date=1794300000, revoke_messages=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.ban_chat_member: #{{e.message}}")
      }}
      match telegram.unban_chat_member(BOT, chat_id=chat, user_id=111111111, only_if_banned=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unban_chat_member: #{{e.message}}")
      }}
      match telegram.restrict_chat_member(
        BOT,
        chat_id=chat,
        user_id=111111111,
        permissions=telegram.ChatPermissions{{ can_send_messages: false, can_send_photos: false, can_invite_users: true }},
        use_independent_chat_permissions=true,
        until_date=1794300000,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.restrict_chat_member: #{{e.message}}")
      }}
      match telegram.promote_chat_member(
        BOT,
        chat_id=chat,
        user_id=111111111,
        is_anonymous=false,
        can_manage_chat=true,
        can_delete_messages=true,
        can_manage_video_chats=true,
        can_restrict_members=false,
        can_promote_members=false,
        can_change_info=true,
        can_invite_users=true,
        can_post_stories=false,
        can_edit_stories=false,
        can_delete_stories=false,
        can_post_messages=true,
        can_edit_messages=true,
        can_pin_messages=true,
        can_manage_topics=true,
        can_manage_direct_messages=false,
        can_manage_tags=true,
        can_send_welcome_messages=false,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.promote_chat_member: #{{e.message}}")
      }}
      match telegram.set_chat_administrator_custom_title(BOT, chat_id=chat, user_id=111111111, custom_title="Release captain") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_administrator_custom_title: #{{e.message}}")
      }}
      match telegram.set_chat_member_tag(BOT, chat_id=chat, user_id=111111111, tag="SRE") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_member_tag: #{{e.message}}")
      }}
      match telegram.ban_chat_sender_chat(BOT, chat_id=chat, sender_chat_id=message.chat.id) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.ban_chat_sender_chat: #{{e.message}}")
      }}
      match telegram.unban_chat_sender_chat(BOT, chat_id=chat, sender_chat_id=message.chat.id) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unban_chat_sender_chat: #{{e.message}}")
      }}
      match telegram.set_chat_permissions(
        BOT,
        chat_id=chat,
        permissions=telegram.ChatPermissions{{ can_send_messages: true, can_send_polls: false }},
        use_independent_chat_permissions=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_permissions: #{{e.message}}")
      }}
      match telegram.export_chat_invite_link(BOT, chat_id=chat) {{
        Ok(primary) => {{
          $ echo #{{primary}}
        }}
        Err(e) => fail("telegram.export_chat_invite_link: #{{e.message}}")
      }}
      match telegram.create_chat_invite_link(BOT, chat_id=chat, name="Spring", expire_date=1794300000, member_limit=25, creates_join_request=false) {{
        Ok(link) => {{
          match telegram.edit_chat_invite_link(
            BOT,
            chat_id=chat,
            invite_link=link.invite_link,
            name="Summer",
            expire_date=1794400000,
            member_limit=50,
            creates_join_request=false,
          ) {{
            Ok(edited) => {{
              $ echo #{{edited.invite_link}}
            }}
            Err(e) => fail("telegram.edit_chat_invite_link: #{{e.message}}")
          }}
          match telegram.revoke_chat_invite_link(BOT, chat_id=chat, invite_link=link.invite_link) {{
            Ok(revoked) => {{
              $ echo #{{revoked.invite_link}}
            }}
            Err(e) => fail("telegram.revoke_chat_invite_link: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.create_chat_invite_link: #{{e.message}}")
      }}
      match telegram.create_chat_subscription_invite_link(BOT, chat_id="@ops_channel", name="Pro", subscription_period=2592000, subscription_price=250) {{
        Ok(paid) => {{
          match telegram.edit_chat_subscription_invite_link(BOT, chat_id="@ops_channel", invite_link=paid.invite_link, name="Pro plus") {{
            Ok(edited) => {{
              $ echo #{{edited.invite_link}}
            }}
            Err(e) => fail("telegram.edit_chat_subscription_invite_link: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.create_chat_subscription_invite_link: #{{e.message}}")
      }}
      match telegram.approve_chat_join_request(BOT, chat_id=chat, user_id=444444444) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.approve_chat_join_request: #{{e.message}}")
      }}
      match telegram.decline_chat_join_request(BOT, chat_id=chat, user_id=444444444) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.decline_chat_join_request: #{{e.message}}")
      }}
      match telegram.answer_chat_join_request_query(BOT, chat_join_request_query_id="jq-1", result=Approve) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_chat_join_request_query: #{{e.message}}")
      }}
      match telegram.send_chat_join_request_web_app(BOT, chat_join_request_query_id="jq-1", web_app_url="https://example.com/join") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_chat_join_request_web_app: #{{e.message}}")
      }}
      match telegram.set_chat_photo(BOT, chat_id=chat, photo="/srv/acme/widgets/group.png") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_photo: #{{e.message}}")
      }}
      match telegram.delete_chat_photo(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_chat_photo: #{{e.message}}")
      }}
      match telegram.set_chat_title(BOT, chat_id=chat, title="Drift — 運用") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_title: #{{e.message}}")
      }}
      match telegram.set_chat_description(BOT, chat_id=chat, description="Deploys and dashboards") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_description: #{{e.message}}")
      }}
      match telegram.pin_chat_message(BOT, business_connection_id="bc-1", chat_id=chat, message_id=message.message_id, disable_notification=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.pin_chat_message: #{{e.message}}")
      }}
      match telegram.unpin_chat_message(BOT, business_connection_id="bc-1", chat_id=chat, message_id=message.message_id) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unpin_chat_message: #{{e.message}}")
      }}
      match telegram.unpin_all_chat_messages(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unpin_all_chat_messages: #{{e.message}}")
      }}
      match telegram.set_chat_sticker_set(BOT, chat_id=chat, sticker_set_name="HotCherry") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_sticker_set: #{{e.message}}")
      }}
      match telegram.delete_chat_sticker_set(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_chat_sticker_set: #{{e.message}}")
      }}
      match telegram.get_chat(BOT, chat_id=chat) {{
        Ok(info) => {{
          $ echo #{{info.title ?? ""}} #{{int.to_str(info.max_reaction_count)}} #{{str.from_enum(info.type)}}
        }}
        Err(e) => fail("telegram.get_chat: #{{e.message}}")
      }}
      match telegram.get_chat_administrators(BOT, chat_id=chat, return_bots=true) {{
        Ok(admins) => {{
          for admin in admins {{
            $ echo #{{str.from_enum(admin.status)}} #{{int.to_str(admin.user.id)}} #{{admin.custom_title ?? ""}}
          }}
        }}
        Err(e) => fail("telegram.get_chat_administrators: #{{e.message}}")
      }}
      match telegram.get_chat_member_count(BOT, chat_id=chat) {{
        Ok(count) => {{
          $ echo #{{int.to_str(count)}}
        }}
        Err(e) => fail("telegram.get_chat_member_count: #{{e.message}}")
      }}
      match telegram.get_chat_member(BOT, chat_id=chat, user_id=111111111) {{
        Ok(member) => {{
          $ echo #{{str.from_enum(member.status)}} #{{member.tag ?? ""}}
        }}
        Err(e) => fail("telegram.get_chat_member: #{{e.message}}")
      }}
      match telegram.get_chat_share_theme_backdrops(BOT) {{
        Ok(themes) => {{
          for backdrop in themes.backdrops {{
            $ echo #{{int.to_str(backdrop.id)}} #{{backdrop.name}} #{{int.to_str(backdrop.colors.center_color)}}
          }}
        }}
        Err(e) => fail("telegram.get_chat_share_theme_backdrops: #{{e.message}}")
      }}
      match telegram.get_user_personal_chat_messages(BOT, user_id=111111111, limit=5) {{
        Ok(notes) => {{
          for note in notes {{
            $ echo #{{int.to_str(note.message_id)}} #{{note.text ?? ""}}
          }}
        }}
        Err(e) => fail("telegram.get_user_personal_chat_messages: #{{e.message}}")
      }}
      match telegram.get_forum_topic_icon_stickers(BOT) {{
        Ok(icons) => {{
          for icon in icons {{
            $ echo #{{icon.custom_emoji_id ?? ""}} #{{icon.emoji ?? ""}}
          }}
        }}
        Err(e) => fail("telegram.get_forum_topic_icon_stickers: #{{e.message}}")
      }}
      match telegram.create_forum_topic(BOT, chat_id=chat, name="Releases", icon_color=7322096, icon_custom_emoji_id="5434144690511290129") {{
        Ok(topic) => {{
          $ echo #{{topic.name}} #{{int.to_str(topic.icon_color)}} #{{int.to_str(topic.message_thread_id)}}
          match telegram.edit_forum_topic(BOT, chat_id=chat, message_thread_id=topic.message_thread_id, name="Shipped", icon_custom_emoji_id="5312536423851630001") {{
            Ok() => {{ }}
            Err(e) => fail("telegram.edit_forum_topic: #{{e.message}}")
          }}
          match telegram.close_forum_topic(BOT, chat_id=chat, message_thread_id=topic.message_thread_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.close_forum_topic: #{{e.message}}")
          }}
          match telegram.reopen_forum_topic(BOT, chat_id=chat, message_thread_id=topic.message_thread_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.reopen_forum_topic: #{{e.message}}")
          }}
          match telegram.unpin_all_forum_topic_messages(BOT, chat_id=chat, message_thread_id=topic.message_thread_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.unpin_all_forum_topic_messages: #{{e.message}}")
          }}
          match telegram.delete_forum_topic(BOT, chat_id=chat, message_thread_id=topic.message_thread_id) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.delete_forum_topic: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.create_forum_topic: #{{e.message}}")
      }}
      match telegram.edit_general_forum_topic(BOT, chat_id=chat, name="Main") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_general_forum_topic: #{{e.message}}")
      }}
      match telegram.close_general_forum_topic(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.close_general_forum_topic: #{{e.message}}")
      }}
      match telegram.reopen_general_forum_topic(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.reopen_general_forum_topic: #{{e.message}}")
      }}
      match telegram.hide_general_forum_topic(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.hide_general_forum_topic: #{{e.message}}")
      }}
      match telegram.unhide_general_forum_topic(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unhide_general_forum_topic: #{{e.message}}")
      }}
      match telegram.unpin_all_general_forum_topic_messages(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.unpin_all_general_forum_topic_messages: #{{e.message}}")
      }}
      match telegram.get_user_chat_boosts(BOT, chat_id=chat, user_id=111111111) {{
        Ok(boosted) => {{
          for boost in boosted.boosts {{
            $ echo #{{boost.boost_id}} #{{int.to_str(boost.add_date)}} #{{str.from_enum(boost.source.source)}}
          }}
        }}
        Err(e) => fail("telegram.get_user_chat_boosts: #{{e.message}}")
      }}
      match telegram.get_managed_bot_token(BOT, user_id=8800000001) {{
        Ok(secret) => {{
          $ echo #{{secret}}
        }}
        Err(e) => fail("telegram.get_managed_bot_token: #{{e.message}}")
      }}
      match telegram.replace_managed_bot_token(BOT, user_id=8800000001) {{
        Ok(fresh) => {{
          $ echo #{{fresh}}
        }}
        Err(e) => fail("telegram.replace_managed_bot_token: #{{e.message}}")
      }}
      match telegram.set_managed_bot_access_settings(BOT, user_id=8800000001, is_access_restricted=true, added_user_ids=[ 111111111, 222222222 ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_managed_bot_access_settings: #{{e.message}}")
      }}
      match telegram.get_managed_bot_access_settings(BOT, user_id=8800000001) {{
        Ok(access) => {{
          if access.is_access_restricted {{
            $ echo restricted
          }}
          added := access.added_users
          if added != nil {{
            for user in added {{
              $ echo #{{int.to_str(user.id)}} #{{user.first_name}}
            }}
          }}
        }}
        Err(e) => fail("telegram.get_managed_bot_access_settings: #{{e.message}}")
      }}
      match telegram.set_my_settings(
        BOT,
        supports_inline_queries=true,
        inline_query_placeholder="deploy what?",
        needs_inline_query_location=false,
        inline_feedback_share_denominator=100,
        can_join_groups=true,
        can_read_all_group_messages=false,
        can_connect_to_business=false,
        can_manage_bots=true,
        supports_guest_queries=false,
        supports_join_request_queries=false,
        has_topics_enabled=true,
        allows_users_to_create_topics=false,
        has_topic_sidebar=true,
        can_communicate_with_bots=true,
        callback_query_mode=Auto,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_settings: #{{e.message}}")
      }}
      match telegram.set_my_commands(
        BOT,
        commands=[
          telegram.BotCommand{{ command: "status", description: "Show what the bot is doing" }},
          telegram.BotCommand{{ command: "deploy", description: "Deploy a build", is_ephemeral: true }},
        ],
        scope=telegram.BotCommandScope{{ type: Chat_Member, chat_id: chat, user_id: 111111111 }},
        language_code="sv",
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_commands: #{{e.message}}")
      }}
      match telegram.get_my_commands(BOT, scope=telegram.BotCommandScope{{ type: All_Private_Chats }}, language_code="sv") {{
        Ok(commands) => {{
          for command in commands {{
            $ echo #{{command.command}} #{{command.description}}
          }}
        }}
        Err(e) => fail("telegram.get_my_commands: #{{e.message}}")
      }}
      match telegram.delete_my_commands(BOT, scope=telegram.BotCommandScope{{ type: Chat_Member, chat_id: chat, user_id: 111111111 }}, language_code="sv") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_my_commands: #{{e.message}}")
      }}
      match telegram.set_my_name(BOT, name="Drift — 運用", language_code="sv") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_name: #{{e.message}}")
      }}
      match telegram.get_my_name(BOT, language_code="sv") {{
        Ok(shown) => {{
          $ echo #{{shown.name}}
        }}
        Err(e) => fail("telegram.get_my_name: #{{e.message}}")
      }}
      match telegram.set_my_description(BOT, description="Deploys and dashboards", language_code="sv") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_description: #{{e.message}}")
      }}
      match telegram.get_my_description(BOT, language_code="sv") {{
        Ok(about) => {{
          $ echo #{{about.description}}
        }}
        Err(e) => fail("telegram.get_my_description: #{{e.message}}")
      }}
      match telegram.set_my_short_description(BOT, short_description="Deploys", language_code="sv") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_short_description: #{{e.message}}")
      }}
      match telegram.get_my_short_description(BOT, language_code="sv") {{
        Ok(about) => {{
          $ echo #{{about.short_description}}
        }}
        Err(e) => fail("telegram.get_my_short_description: #{{e.message}}")
      }}
      match telegram.set_my_profile_photo(BOT, photo=telegram.InputProfilePhoto{{ type: Static, photo: "/srv/acme/widgets/me.png" }}) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_profile_photo: #{{e.message}}")
      }}
      match telegram.set_my_profile_photo(BOT, photo=telegram.InputProfilePhoto{{ type: Animated, animation: "CgACAgQAAxkDAAIprofile", main_frame_timestamp: 2.5 }}) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_profile_photo: #{{e.message}}")
      }}
      match telegram.remove_my_profile_photo(BOT) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.remove_my_profile_photo: #{{e.message}}")
      }}
      match telegram.set_chat_menu_button(
        BOT,
        chat_id=message.chat.id,
        menu_button=telegram.MenuButton{{ type: Web_App, text: "Open", web_app: telegram.WebAppInfo{{ url: "https://example.com/app" }} }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_menu_button: #{{e.message}}")
      }}
      match telegram.set_chat_menu_button(BOT, menu_button=telegram.MenuButton{{ type: Commands }}) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_chat_menu_button: #{{e.message}}")
      }}
      match telegram.get_chat_menu_button(BOT, chat_id=message.chat.id) {{
        Ok(button) => {{
          app := button.web_app
          if app != nil {{
            $ echo #{{str.from_enum(button.type)}} #{{button.text ?? ""}} #{{app.url}}
          }}
        }}
        Err(e) => fail("telegram.get_chat_menu_button: #{{e.message}}")
      }}
      match telegram.set_my_default_administrator_rights(
        BOT,
        rights=telegram.ChatAdministratorRights{{
          is_anonymous: false,
          can_manage_chat: true,
          can_delete_messages: true,
          can_manage_video_chats: false,
          can_restrict_members: true,
          can_promote_members: false,
          can_change_info: false,
          can_invite_users: true,
          can_post_stories: false,
          can_edit_stories: false,
          can_delete_stories: false,
          can_post_messages: true,
          can_pin_messages: true,
          can_send_welcome_messages: false,
        }},
        for_channels=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_my_default_administrator_rights: #{{e.message}}")
      }}
      match telegram.get_my_default_administrator_rights(BOT, for_channels=true) {{
        Ok(rights) => {{
          if rights.can_delete_messages {{
            $ echo can delete
          }}
        }}
        Err(e) => fail("telegram.get_my_default_administrator_rights: #{{e.message}}")
      }}
      match telegram.verify_user(
        BOT,
        user_id=111111111,
        custom_description="Staff at Acme",
        custom_description_parse_mode=Html,
        custom_description_entities=[ telegram.MessageEntity{{ type: Text_Link, offset: 0, length: 5, url: "https://example.com/org" }} ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.verify_user: #{{e.message}}")
      }}
      match telegram.verify_chat(
        BOT,
        chat_id=chat,
        custom_description="Acme's drift room",
        custom_description_parse_mode=Html,
        custom_description_entities=[ telegram.MessageEntity{{ type: Text_Link, offset: 0, length: 4, url: "https://example.com/org" }} ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.verify_chat: #{{e.message}}")
      }}
      match telegram.remove_user_verification(BOT, user_id=111111111) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.remove_user_verification: #{{e.message}}")
      }}
      match telegram.remove_chat_verification(BOT, chat_id=chat) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.remove_chat_verification: #{{e.message}}")
      }}
      match telegram.send_sticker(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        sticker="/srv/acme/widgets/rocket.webp",
        emoji="🚀",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(sent) => {{
          shown := sent.sticker
          if shown != nil {{
            $ echo #{{shown.file_id}} #{{shown.set_name ?? ""}} #{{str.from_enum(shown.type)}}
          }}
        }}
        Err(e) => fail("telegram.send_sticker: #{{e.message}}")
      }}
      match telegram.send_sticker(BOT, chat_id=chat, sticker="CAACAgIAAxkBAAISfFcvRocket") {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_sticker: #{{e.message}}")
      }}
      match telegram.send_sticker(BOT, chat_id=chat, sticker="https://example.com/rocket.webp") {{
        Ok(_) => {{ }}
        Err(e) => fail("telegram.send_sticker: #{{e.message}}")
      }}
      match telegram.upload_sticker_file(BOT, user_id=111111111, sticker="/srv/acme/widgets/rocket.webp", sticker_format=Static) {{
        Ok(uploaded) => {{
          $ echo #{{uploaded.file_id}} #{{uploaded.file_path ?? ""}}
        }}
        Err(e) => fail("telegram.upload_sticker_file: #{{e.message}}")
      }}
      match telegram.upload_sticker_file(BOT, user_id=111111111, sticker="/srv/acme/widgets/spin.tgs", sticker_format=Animated) {{
        Ok(uploaded) => {{
          $ echo #{{uploaded.file_unique_id}}
        }}
        Err(e) => fail("telegram.upload_sticker_file: #{{e.message}}")
      }}
      match telegram.upload_sticker_file(BOT, user_id=111111111, sticker="/srv/acme/widgets/spin.webm", sticker_format=Video) {{
        Ok(uploaded) => {{
          $ echo #{{uploaded.file_id}}
        }}
        Err(e) => fail("telegram.upload_sticker_file: #{{e.message}}")
      }}
      match telegram.create_new_sticker_set(
        BOT,
        user_id=111111111,
        name="drift_by_afkd_drift_bot",
        title="Drift — 運用",
        stickers=[
          telegram.InputSticker{{
            sticker: "/srv/acme/widgets/rocket.webp",
            format: Static,
            emoji_list: [ "🚀", "🛰" ],
            keywords: [ "rocket", "drift" ],
          }},
          telegram.InputSticker{{
            sticker: "CAACAgIAAxkBAAISflcvUpload",
            format: Video,
            emoji_list: [ "🎬" ],
            mask_position: telegram.MaskPosition{{ point: Eyes, x_shift: 0.5, y_shift: 0.25, scale: 1.5 }},
          }},
        ],
        sticker_type="mask",
        needs_repainting=false,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.create_new_sticker_set: #{{e.message}}")
      }}
      match telegram.get_sticker_set(BOT, name="drift_by_afkd_drift_bot") {{
        Ok(found) => {{
          $ echo #{{found.title}} #{{str.from_enum(found.sticker_type)}}
          for sticker in found.stickers {{
            $ echo #{{sticker.file_id}} #{{sticker.emoji ?? ""}} #{{str.from_enum(sticker.type)}}
            mask := sticker.mask_position
            if mask != nil {{
              $ echo #{{str.from_enum(mask.point)}}
            }}
          }}
          cover := found.thumbnail
          if cover != nil {{
            $ echo #{{cover.file_id}}
          }}
        }}
        Err(e) => fail("telegram.get_sticker_set: #{{e.message}}")
      }}
      match telegram.get_custom_emoji_stickers(BOT, custom_emoji_ids=[ "5434144690511290129", "5312536423851630001" ]) {{
        Ok(emoji) => {{
          for sticker in emoji {{
            $ echo #{{sticker.custom_emoji_id ?? ""}} #{{sticker.emoji ?? ""}}
          }}
        }}
        Err(e) => fail("telegram.get_custom_emoji_stickers: #{{e.message}}")
      }}
      match telegram.add_sticker_to_set(
        BOT,
        user_id=111111111,
        name="drift_by_afkd_drift_bot",
        sticker=telegram.InputSticker{{ sticker: "/srv/acme/widgets/rocket.webp", format: Animated, emoji_list: [ "🔥" ] }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.add_sticker_to_set: #{{e.message}}")
      }}
      match telegram.replace_sticker_in_set(
        BOT,
        user_id=111111111,
        name="drift_by_afkd_drift_bot",
        old_sticker="CAACAgIAAxkBAAISfFcvRocket",
        sticker=telegram.InputSticker{{ sticker: "CAACAgIAAxkBAAISflcvUpload", format: Static, emoji_list: [ "🔁" ] }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.replace_sticker_in_set: #{{e.message}}")
      }}
      match telegram.set_sticker_position_in_set(BOT, sticker="CAACAgIAAxkBAAISfFcvRocket", position=0) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_position_in_set: #{{e.message}}")
      }}
      match telegram.set_sticker_emoji_list(BOT, sticker="CAACAgIAAxkBAAISfFcvRocket", emoji_list=[ "🚀", "✨" ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_emoji_list: #{{e.message}}")
      }}
      match telegram.set_sticker_keywords(BOT, sticker="CAACAgIAAxkBAAISfFcvRocket", keywords=[ "rocket", "launch" ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_keywords: #{{e.message}}")
      }}
      match telegram.set_sticker_mask_position(
        BOT,
        sticker="CAACAgIAAxkBAAISfFcvRocket",
        mask_position=telegram.MaskPosition{{ point: Chin, x_shift: 0.25, y_shift: 0.75, scale: 2.5 }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_mask_position: #{{e.message}}")
      }}
      match telegram.set_sticker_set_title(BOT, name="drift_by_afkd_drift_bot", title="Drifted — 運用") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_set_title: #{{e.message}}")
      }}
      match telegram.set_sticker_set_thumbnail(
        BOT,
        name="drift_by_afkd_drift_bot",
        user_id=111111111,
        thumbnail="/srv/acme/widgets/thumb.webp",
        format=Static,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_set_thumbnail: #{{e.message}}")
      }}
      match telegram.set_sticker_set_thumbnail(
        BOT,
        name="drift_by_afkd_drift_bot",
        user_id=111111111,
        thumbnail="CAACAgIAAxkBAAISfFcvRocket",
        format=Video,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_sticker_set_thumbnail: #{{e.message}}")
      }}
      match telegram.set_custom_emoji_sticker_set_thumbnail(BOT, name="emoji_by_afkd_drift_bot", custom_emoji_id="5434144690511290129") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_custom_emoji_sticker_set_thumbnail: #{{e.message}}")
      }}
      match telegram.delete_sticker_from_set(BOT, sticker="CAACAgIAAxkBAAISfFcvRocket") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_sticker_from_set: #{{e.message}}")
      }}
      match telegram.delete_sticker_set(BOT, name="drift_by_afkd_drift_bot") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_sticker_set: #{{e.message}}")
      }}
      match telegram.answer_inline_query(
        BOT,
        inline_query_id="1707250583940172845",
        results=[
          telegram.InlineQueryResult{{
            type: Article,
            id: "a1",
            title: "Deploy status",
            input_message_content: telegram.InputMessageContent{{ message_text: "all green ✓" }},
            description: "the latest deploy",
          }},
          telegram.InlineQueryResult{{
            type: Photo,
            id: "p1",
            photo_url: "https://example.com/p.jpg",
            thumbnail_url: "https://example.com/t.jpg",
            photo_width: 640,
            photo_height: 480,
          }},
        ],
        cache_time=30,
        is_personal=true,
        next_offset="20",
        button=telegram.InlineQueryResultsButton{{ text: "Open the app", web_app: telegram.WebAppInfo{{ url: "https://example.com/app" }} }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_inline_query: #{{e.message}}")
      }}
      match telegram.answer_inline_query(
        BOT,
        inline_query_id="1707250583940172846",
        results=[],
        button=telegram.InlineQueryResultsButton{{ text: "Sign in", start_parameter: "login" }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_inline_query: #{{e.message}}")
      }}
      match telegram.answer_web_app_query(
        BOT,
        web_app_query_id="webapp-1",
        result=telegram.InlineQueryResult{{
          type: Article,
          id: "w1",
          title: "From the app",
          input_message_content: telegram.InputMessageContent{{ message_text: "done" }},
        }},
      ) {{
        Ok(sent) => {{
          $ echo #{{sent.inline_message_id ?? ""}}
        }}
        Err(e) => fail("telegram.answer_web_app_query: #{{e.message}}")
      }}
      match telegram.save_prepared_inline_message(
        BOT,
        user_id=111111111,
        result=telegram.InlineQueryResult{{
          type: Article,
          id: "pr1",
          title: "Prepared",
          input_message_content: telegram.InputMessageContent{{ message_text: "see you there" }},
        }},
        allow_user_chats=true,
        allow_bot_chats=false,
        allow_group_chats=true,
        allow_channel_chats=false,
      ) {{
        Ok(prepared) => {{
          $ echo #{{prepared.id}} #{{int.to_str(prepared.expiration_date)}}
        }}
        Err(e) => fail("telegram.save_prepared_inline_message: #{{e.message}}")
      }}
      match telegram.save_prepared_keyboard_button(
        BOT,
        user_id=111111111,
        button=telegram.KeyboardButton{{
          text: "Pick people",
          request_users: telegram.KeyboardButtonRequestUsers{{ request_id: 1, user_is_bot: false, max_quantity: 3 }},
        }},
      ) {{
        Ok(prepared) => {{
          $ echo #{{prepared.id}}
        }}
        Err(e) => fail("telegram.save_prepared_keyboard_button: #{{e.message}}")
      }}
      match telegram.send_invoice(
        BOT,
        chat_id=chat,
        title="Poster",
        description="A poster of a drift",
        payload="poster-1",
        currency="EUR",
        prices=[ telegram.LabeledPrice{{ label: "Poster", amount: 500 }}, telegram.LabeledPrice{{ label: "Tax", amount: 125 }} ],
        message_thread_id=7,
        direct_messages_topic_id=9,
        provider_token="381764678:TEST:1234",
        max_tip_amount=500,
        suggested_tip_amounts=[ 100, 300, 500 ],
        start_parameter="poster",
        provider_data="{{\"receipt\":1}}",
        photo_url="https://example.com/poster.jpg",
        photo_size=20480,
        photo_width=640,
        photo_height=480,
        need_name=true,
        need_phone_number=true,
        need_email=true,
        need_shipping_address=true,
        send_phone_number_to_provider=false,
        send_email_to_provider=true,
        is_flexible=true,
        disable_notification=true,
        protect_content=true,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Pay", pay: true }} ] ],
        }},
      ) {{
        Ok(invoiced) => {{
          $ echo #{{int.to_str(invoiced.message_id)}}
        }}
        Err(e) => fail("telegram.send_invoice: #{{e.message}}")
      }}
      match telegram.create_invoice_link(
        BOT,
        business_connection_id="bc-1",
        title="Pass",
        description="A month of drifting",
        payload="pass-1",
        currency="XTR",
        prices=[ telegram.LabeledPrice{{ label: "Pass", amount: 100 }} ],
        subscription_period=2592000,
        provider_token="",
        max_tip_amount=0,
        suggested_tip_amounts=[],
        provider_data="{{}}",
        photo_url="https://example.com/pass.jpg",
        photo_size=4096,
        photo_width=320,
        photo_height=240,
        need_name=true,
        need_phone_number=false,
        need_email=true,
        need_shipping_address=false,
        send_phone_number_to_provider=false,
        send_email_to_provider=false,
        is_flexible=false,
      ) {{
        Ok(link) => {{
          $ echo #{{link}}
        }}
        Err(e) => fail("telegram.create_invoice_link: #{{e.message}}")
      }}
      match telegram.answer_shipping_query(
        BOT,
        shipping_query_id="2260918473510284761",
        is_ok=true,
        shipping_options=[
          telegram.ShippingOption{{
            id: "post",
            title: "Post",
            prices: [ telegram.LabeledPrice{{ label: "Postage", amount: 500 }} ],
          }},
        ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_shipping_query: #{{e.message}}")
      }}
      match telegram.answer_shipping_query(BOT, shipping_query_id="2260918473510284762", is_ok=false, error_message="We do not ship there") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_shipping_query: #{{e.message}}")
      }}
      match telegram.answer_pre_checkout_query(BOT, pre_checkout_query_id="pq-1", is_ok=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_pre_checkout_query: #{{e.message}}")
      }}
      match telegram.answer_pre_checkout_query(BOT, pre_checkout_query_id="pq-2", is_ok=false, error_message="Sold out") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.answer_pre_checkout_query: #{{e.message}}")
      }}
      match telegram.get_my_star_balance(BOT) {{
        Ok(balance) => {{
          $ echo #{{int.to_str(balance.amount)}}
        }}
        Err(e) => fail("telegram.get_my_star_balance: #{{e.message}}")
      }}
      match telegram.get_star_transactions(BOT, offset=0, limit=10) {{
        Ok(history) => {{
          for transaction in history.transactions {{
            $ echo #{{transaction.id}} #{{int.to_str(transaction.amount)}}
          }}
        }}
        Err(e) => fail("telegram.get_star_transactions: #{{e.message}}")
      }}
      match telegram.refund_star_payment(BOT, user_id=111111111, telegram_payment_charge_id="ch-1") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.refund_star_payment: #{{e.message}}")
      }}
      match telegram.edit_user_star_subscription(BOT, user_id=111111111, telegram_payment_charge_id="sub-1", is_canceled=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.edit_user_star_subscription: #{{e.message}}")
      }}
      match telegram.get_available_gifts(BOT) {{
        Ok(available) => {{
          for gift in available.gifts {{
            $ echo #{{gift.id}} #{{int.to_str(gift.star_count)}}
          }}
        }}
        Err(e) => fail("telegram.get_available_gifts: #{{e.message}}")
      }}
      match telegram.send_gift(
        BOT,
        user_id=111111111,
        gift_id="5170145012310081615",
        pay_for_upgrade=true,
        text="<b>Thanks</b>!",
        text_parse_mode=Html,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_gift: #{{e.message}}")
      }}
      match telegram.send_gift(
        BOT,
        chat_id=chat,
        gift_id="5168103777563050263",
        text="Bold!",
        text_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_gift: #{{e.message}}")
      }}
      match telegram.gift_premium_subscription(
        BOT,
        user_id=111111111,
        month_count=3,
        star_count=1000,
        text="<i>Enjoy</i>",
        text_parse_mode=Html,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.gift_premium_subscription: #{{e.message}}")
      }}
      match telegram.gift_premium_subscription(
        BOT,
        user_id=111111111,
        month_count=12,
        star_count=2500,
        text="Enjoy",
        text_entities=[ telegram.MessageEntity{{ type: Italic, offset: 0, length: 5 }} ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.gift_premium_subscription: #{{e.message}}")
      }}
      match telegram.get_user_gifts(
        BOT,
        user_id=111111111,
        exclude_unlimited=true,
        exclude_limited_upgradable=false,
        exclude_limited_non_upgradable=false,
        exclude_from_blockchain=true,
        exclude_unique=true,
        sort_by_price=true,
        offset="0",
        limit=10,
      ) {{
        Ok(owned) => {{
          $ echo #{{int.to_str(owned.total_count)}} #{{owned.next_offset ?? ""}}
        }}
        Err(e) => fail("telegram.get_user_gifts: #{{e.message}}")
      }}
      match telegram.get_chat_gifts(
        BOT,
        chat_id=chat,
        exclude_unsaved=false,
        exclude_saved=false,
        exclude_unlimited=true,
        exclude_limited_upgradable=false,
        exclude_limited_non_upgradable=true,
        exclude_from_blockchain=true,
        exclude_unique=true,
        sort_by_price=true,
        offset="",
        limit=5,
      ) {{
        Ok(owned) => {{
          $ echo #{{int.to_str(owned.total_count)}} #{{owned.next_offset ?? ""}}
        }}
        Err(e) => fail("telegram.get_chat_gifts: #{{e.message}}")
      }}
      match telegram.get_unique_gift(BOT, name="PlushPepe-1") {{
        Ok(unique) => {{
          $ echo #{{unique.name}} #{{unique.base_name}} #{{int.to_str(unique.number)}}
        }}
        Err(e) => fail("telegram.get_unique_gift: #{{e.message}}")
      }}
      match telegram.convert_gift_to_stars(BOT, business_connection_id="bc-1", owned_gift_id="regular") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.convert_gift_to_stars: #{{e.message}}")
      }}
      match telegram.upgrade_gift(BOT, business_connection_id="bc-1", owned_gift_id="regular_two", keep_original_details=true, star_count=100) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.upgrade_gift: #{{e.message}}")
      }}
      match telegram.transfer_gift(BOT, business_connection_id="bc-1", owned_gift_id="unique", new_owner_chat_id=111111111, star_count=25) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.transfer_gift: #{{e.message}}")
      }}
      match telegram.get_business_connection(BOT, business_connection_id="bc-1") {{
        Ok(connection) => {{
          $ echo #{{connection.id}} #{{int.to_str(connection.user.id)}} #{{int.to_str(connection.user_chat_id)}} #{{int.to_str(connection.date)}}
        }}
        Err(e) => fail("telegram.get_business_connection: #{{e.message}}")
      }}
      match telegram.read_business_message(BOT, business_connection_id="bc-1", chat_id=111111111, message_id=42) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.read_business_message: #{{e.message}}")
      }}
      match telegram.delete_business_messages(BOT, business_connection_id="bc-1", message_ids=[ 41, 42 ]) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_business_messages: #{{e.message}}")
      }}
      match telegram.set_business_account_name(BOT, business_connection_id="bc-1", first_name="Anna", last_name="Widgets") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_name: #{{e.message}}")
      }}
      match telegram.set_business_account_username(BOT, business_connection_id="bc-1", username="anna_widgets") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_username: #{{e.message}}")
      }}
      match telegram.set_business_account_bio(BOT, business_connection_id="bc-1", bio="Widgets, made to last") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_bio: #{{e.message}}")
      }}
      match telegram.set_business_account_profile_photo(
        BOT,
        business_connection_id="bc-1",
        photo=telegram.InputProfilePhoto{{ type: Static, photo: "/srv/acme/widgets/me.png" }},
        is_public=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_profile_photo: #{{e.message}}")
      }}
      match telegram.set_business_account_profile_photo(
        BOT,
        business_connection_id="bc-1",
        photo=telegram.InputProfilePhoto{{ type: Animated, animation: "CgACAgQAAxkDAAIprofile", main_frame_timestamp: 2.5 }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_profile_photo: #{{e.message}}")
      }}
      match telegram.remove_business_account_profile_photo(BOT, business_connection_id="bc-1", is_public=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.remove_business_account_profile_photo: #{{e.message}}")
      }}
      match telegram.set_business_account_gift_settings(
        BOT,
        business_connection_id="bc-1",
        show_gift_button=true,
        accepted_gift_types=telegram.AcceptedGiftTypes{{
          unlimited_gifts: true,
          limited_gifts: true,
          unique_gifts: false,
          premium_subscription: true,
          gifts_from_channels: false,
        }},
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_business_account_gift_settings: #{{e.message}}")
      }}
      match telegram.get_business_account_star_balance(BOT, business_connection_id="bc-1") {{
        Ok(balance) => {{
          $ echo #{{int.to_str(balance.amount)}}
          nanos := balance.nanostar_amount
          if nanos != nil {{
            $ echo #{{int.to_str(nanos)}}
          }}
        }}
        Err(e) => fail("telegram.get_business_account_star_balance: #{{e.message}}")
      }}
      match telegram.transfer_business_account_stars(BOT, business_connection_id="bc-1", star_count=50) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.transfer_business_account_stars: #{{e.message}}")
      }}
      match telegram.get_business_account_gifts(
        BOT,
        business_connection_id="bc-1",
        exclude_unsaved=false,
        exclude_saved=false,
        exclude_unlimited=true,
        exclude_limited_upgradable=false,
        exclude_limited_non_upgradable=true,
        exclude_unique=true,
        exclude_from_blockchain=true,
        sort_by_price=true,
        offset="",
        limit=5,
      ) {{
        Ok(owned) => {{
          $ echo #{{int.to_str(owned.total_count)}} #{{owned.next_offset ?? ""}}
        }}
        Err(e) => fail("telegram.get_business_account_gifts: #{{e.message}}")
      }}
      match telegram.delete_business_account_gift(BOT, business_connection_id="bc-1", owned_gift_id="regular_two") {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_business_account_gift: #{{e.message}}")
      }}
      match telegram.post_story(
        BOT,
        business_connection_id="bc-1",
        content=telegram.InputStoryContent{{ type: Photo, photo: "/srv/acme/widgets/story.jpg" }},
        active_period=86400,
        caption="*Open* today",
        parse_mode=Markdown_V2,
        areas=[
          telegram.StoryArea{{
            position: telegram.AreaPosition{{
              x_percentage: 50.0,
              y_percentage: 80.0,
              width_percentage: 40.0,
              height_percentage: 10.0,
              rotation_angle: 0.0,
              corner_radius_percentage: 5.0,
            }},
            type: telegram.StoryAreaType{{ type: Link, url: "https://example.com/open" }},
          }},
        ],
        post_to_chat_page=true,
        protect_content=false,
      ) {{
        Ok(story) => {{
          $ echo #{{int.to_str(story.id)}} #{{int.to_str(story.chat.id)}}
        }}
        Err(e) => fail("telegram.post_story: #{{e.message}}")
      }}
      match telegram.post_story(
        BOT,
        business_connection_id="bc-1",
        content=telegram.InputStoryContent{{
          type: Video,
          video: "BAACAgQAAxkDAAIstory",
          duration: 12.5,
          cover_frame_timestamp: 1.5,
        }},
        active_period=21600,
        caption="Open today",
        caption_entities=[ telegram.MessageEntity{{ type: Bold, offset: 0, length: 4 }} ],
      ) {{
        Ok(story) => {{
          $ echo #{{int.to_str(story.id)}}
        }}
        Err(e) => fail("telegram.post_story: #{{e.message}}")
      }}
      match telegram.repost_story(
        BOT,
        business_connection_id="bc-1",
        from_chat_id=111111111,
        from_story_id=7,
        active_period=43200,
        post_to_chat_page=true,
        protect_content=true,
      ) {{
        Ok(story) => {{
          $ echo #{{int.to_str(story.id)}} #{{int.to_str(story.chat.id)}}
        }}
        Err(e) => fail("telegram.repost_story: #{{e.message}}")
      }}
      match telegram.edit_story(
        BOT,
        business_connection_id="bc-1",
        story_id=7,
        content=telegram.InputStoryContent{{ type: Photo, photo: "CgACAgQAAxkDAAIstoryphoto" }},
        caption="<b>Closed</b>",
        parse_mode=Html,
        areas=[
          telegram.StoryArea{{
            position: telegram.AreaPosition{{
              x_percentage: 20.0,
              y_percentage: 20.0,
              width_percentage: 30.0,
              height_percentage: 10.0,
              rotation_angle: 15.0,
              corner_radius_percentage: 0.0,
            }},
            type: telegram.StoryAreaType{{ type: Unique_Gift, name: "PlushPepe-1" }},
          }},
        ],
      ) {{
        Ok(story) => {{
          $ echo #{{int.to_str(story.id)}}
        }}
        Err(e) => fail("telegram.edit_story: #{{e.message}}")
      }}
      match telegram.edit_story(
        BOT,
        business_connection_id="bc-1",
        story_id=8,
        content=telegram.InputStoryContent{{ type: Photo, photo: "/srv/acme/widgets/story.jpg" }},
        caption="Closed",
        caption_entities=[ telegram.MessageEntity{{ type: Italic, offset: 0, length: 6 }} ],
      ) {{
        Ok(story) => {{
          $ echo #{{int.to_str(story.id)}}
        }}
        Err(e) => fail("telegram.edit_story: #{{e.message}}")
      }}
      match telegram.delete_story(BOT, business_connection_id="bc-1", story_id=7) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_story: #{{e.message}}")
      }}
      match telegram.send_rich_message(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        direct_messages_topic_id=9,
        rich_message=telegram.InputRichMessage{{
          html: "<h1>Release notes</h1><p>The <b>build</b> is green: <img id='shot'></p>",
          media: [
            telegram.InputRichMessageMedia{{
              id: "shot",
              media: telegram.InputRichMessageMediaMedia{{ type: "photo", media: "/srv/acme/widgets/shot.png" }},
            }},
          ],
          is_rtl: false,
          skip_entity_detection: true,
        }},
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        suggested_post_parameters=telegram.SuggestedPostParameters{{ send_date: 1794300000 }},
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.ReplyMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Open", url: "https://example.com/log" }} ] ],
        }},
      ) {{
        Ok(sent) => {{
          $ echo #{{int.to_str(sent.message_id)}} #{{int.to_str(sent.chat.id)}}
        }}
        Err(e) => fail("telegram.send_rich_message: #{{e.message}}")
      }}
      match telegram.send_rich_message(
        BOT,
        chat_id=chat,
        rich_message=telegram.InputRichMessage{{
          blocks: [
            telegram.InputRichBlock{{ type: Divider }},
            telegram.InputRichBlock{{
              type: Photo,
              photo: telegram.InputMediaPhoto{{ type: Photo, media: "CgACAgQAAxkDAAIrich" }},
            }},
          ],
        }},
      ) {{
        Ok(sent) => {{
          $ echo #{{int.to_str(sent.message_id)}}
        }}
        Err(e) => fail("telegram.send_rich_message: #{{e.message}}")
      }}
      match telegram.send_rich_message(
        BOT,
        chat_id=chat,
        ephemeral_message_parameters=telegram.EphemeralMessageParameters{{ receiver_user_id: 111111111 }},
        rich_message=telegram.InputRichMessage{{ markdown: "*only you* see this" }},
      ) {{
        Ok(sent) => {{
          $ echo #{{int.to_str(sent.message_id)}}
        }}
        Err(e) => fail("telegram.send_rich_message: #{{e.message}}")
      }}
      match telegram.send_rich_message_draft(
        BOT,
        chat_id=message.chat.id,
        message_thread_id=7,
        draft_id=3,
        rich_message=telegram.InputRichMessage{{ markdown: "Thinking about **it**" }},
        can_stop=true,
        keep_on_stop=true,
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.send_rich_message_draft: #{{e.message}}")
      }}
      match telegram.set_passport_data_errors(
        BOT,
        user_id=111111111,
        errors=[
          telegram.PassportElementError{{
            source: Data,
            type: "passport",
            field_name: "birth_date",
            data_hash: "Zm9v",
            message: "The date looks wrong",
          }},
          telegram.PassportElementError{{
            source: Front_Side,
            type: "driver_license",
            file_hash: "YmFy",
            message: "The scan is blurry",
          }},
          telegram.PassportElementError{{
            source: Files,
            type: "utility_bill",
            file_hashes: [ "YQ==", "Yg==" ],
            message: "A page is missing",
          }},
          telegram.PassportElementError{{
            source: Unspecified,
            type: "address",
            element_hash: "YmF6",
            message: "Check it again",
          }},
        ],
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_passport_data_errors: #{{e.message}}")
      }}
      match telegram.send_game(
        BOT,
        business_connection_id="bc-1",
        chat_id=chat,
        message_thread_id=7,
        game_short_name="lumberjack",
        disable_notification=true,
        protect_content=false,
        allow_paid_broadcast=false,
        message_effect_id="5104841245755180586",
        reply_parameters=telegram.ReplyParameters{{ message_id: message.message_id }},
        reply_markup=telegram.InlineKeyboardMarkup{{
          inline_keyboard: [ [ telegram.InlineKeyboardButton{{ text: "Play", callback_game: true }} ] ],
        }},
      ) {{
        Ok(game) => {{
          $ echo #{{int.to_str(game.message_id)}} #{{int.to_str(game.chat.id)}}
        }}
        Err(e) => fail("telegram.send_game: #{{e.message}}")
      }}
      match telegram.set_game_score(
        BOT,
        user_id=111111111,
        score=120,
        force=true,
        disable_edit_message=false,
        chat_id=message.chat.id,
        message_id=message.message_id,
      ) {{
        Ok(edited) => {{
          scored := edited
          if scored != nil {{
            $ echo #{{int.to_str(scored.message_id)}}
          }}
        }}
        Err(e) => fail("telegram.set_game_score: #{{e.message}}")
      }}
      match telegram.set_game_score(
        BOT,
        user_id=111111111,
        score=90,
        force=false,
        disable_edit_message=true,
        inline_message_id="BQAAAAxinline",
      ) {{
        Ok(edited) => {{
          scored := edited
          if scored != nil {{
            $ echo #{{int.to_str(scored.message_id)}}
          }}
        }}
        Err(e) => fail("telegram.set_game_score: #{{e.message}}")
      }}
      match telegram.get_game_high_scores(
        BOT,
        user_id=111111111,
        chat_id=message.chat.id,
        message_id=message.message_id,
      ) {{
        Ok(rows) => {{
          for row in rows {{
            $ echo #{{int.to_str(row.position)}} #{{row.user.first_name}} #{{int.to_str(row.score)}}
          }}
        }}
        Err(e) => fail("telegram.get_game_high_scores: #{{e.message}}")
      }}
      match telegram.get_game_high_scores(BOT, user_id=111111111, inline_message_id="BQAAAAxinline") {{
        Ok(rows) => {{
          for row in rows {{
            $ echo #{{int.to_str(row.position)}} #{{int.to_str(row.score)}}
          }}
        }}
        Err(e) => fail("telegram.get_game_high_scores: #{{e.message}}")
      }}
      match telegram.get_me(BOT) {{
        Ok(me) => {{
          $ echo #{{int.to_str(me.id)}}
        }}
        Err(e) => fail("telegram.get_me: #{{e.message}}")
      }}
      match telegram.get_updates(BOT, offset=1, limit=10, timeout=0, allowed_updates=[ Edited_Message, Callback_Query ]) {{
        Ok(updates) => {{
          for pending in updates {{
            $ echo #{{pending.id}}
          }}
        }}
        Err(e) => fail("telegram.get_updates: #{{e.message}}")
      }}
      match telegram.set_webhook(
        BOT,
        url="https://example.com/hook",
        certificate="/srv/acme/widgets/public.pem",
        ip_address="203.0.113.7",
        max_connections=40,
        allowed_updates=[ Edited_Message, Callback_Query ],
        drop_pending_updates=true,
        secret_token="s3cret_token",
      ) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.set_webhook: #{{e.message}}")
      }}
      match telegram.get_webhook_info(BOT) {{
        Ok(info) => {{
          $ echo #{{info.url}} #{{int.to_str(info.pending_update_count)}}
        }}
        Err(e) => fail("telegram.get_webhook_info: #{{e.message}}")
      }}
      match telegram.delete_webhook(BOT, drop_pending_updates=true) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.delete_webhook: #{{e.message}}")
      }}
      match telegram.log_out(BOT) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.log_out: #{{e.message}}")
      }}
      match telegram.close(BOT) {{
        Ok() => {{ }}
        Err(e) => fail("telegram.close: #{{e.message}}")
      }}
    }}
  }}

  on_done proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome) {{
    message := update.message
    if message != nil {{
      match telegram.send_message(
        bot,
        chat_id="#{{int.to_str(message.chat.id)}}",
        text="done in #{{duration.to_str(outcome.duration)}} ✓\n\n完了",
      ) {{
        Ok(sent) => {{
          match telegram.set_message_reaction(BOT, chat_id="#{{int.to_str(message.chat.id)}}", message_id=sent.message_id, reaction=[]) {{
            Ok() => {{ }}
            Err(e) => fail("telegram.set_message_reaction: #{{e.message}}")
          }}
        }}
        Err(e) => fail("telegram.send_message: #{{e.message}}")
      }}
    }}
  }}

  on_fail proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome) {{
    message := update.message
    if message != nil {{
      match telegram.send_message(
        BOT,
        chat_id="#{{int.to_str(message.chat.id)}}",
        text="that failed after #{{duration.to_str(outcome.duration)}}",
      ) {{
        Ok(sent) => {{
          $ echo #{{int.to_str(sent.message_id)}} #{{int.to_str(sent.chat.id)}}
        }}
        Err(e) => fail("telegram.send_message: #{{e.message}}")
      }}
    }}
  }}
}}
"##
        ),
    );
    let (code, report) = validate(home.path());
    assert_eq!(
        code,
        Some(0),
        "every setting and action validates:\n{report}"
    );
}

/// `token` and `chats` are required: a service without either is refused at validate,
/// naming the setting and the service.
#[test]
fn a_service_without_token_or_chats_fails_validate_naming_the_setting() {
    let home = installed();
    for (missing, keep) in [
        ("token", "chats \"-1001234567890\"".to_string()),
        ("chats", format!("token \"{TOKEN}\"")),
    ] {
        write_config(
            home.path(),
            &format!(
                r#"import "afkd"
import "@afkd/telegram"

ops :: service(telegram) {{
  {keep}
  work_dir "/srv/acme/widgets"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    $ true
  }}
}}
"#
            ),
        );
        let (code, report) = validate(home.path());
        assert_eq!(
            code,
            Some(1),
            "a service without {missing} is refused:\n{report}"
        );
        assert!(
            report.contains(&format!(
                r#"missing required setting "{missing}" for service(telegram)"#
            )),
            "the refusal names the setting and the service:\n{report}"
        );
    }
}

/// A slot calling an action the plugin does not declare, and one reading a returning
/// action's result as an error, are each a load error; the same file without them is valid.
#[test]
fn an_undeclared_action_or_a_result_read_as_an_error_is_a_load_error() {
    let home = installed();
    let config = |call: &str| {
        format!(
            r#"import "afkd"
import "std:int"
import "@afkd/telegram"

BOT :: telegram.Bot{{ token: "{TOKEN}" }}

ops :: service(telegram) {{
  token    "{TOKEN}"
  chats    "-1001234567890"
  work_dir "/srv/acme/widgets"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    {call}
  }}
}}
"#
        )
    };
    // The seven actions this release replaced are undeclared now, and the refusal hints at the
    // ones it has: afkd lists them alphabetically and cuts the hint short, so only the first
    // few, `answer_callback_query` and `approve_chat_join_request` among them, are held to show.
    for old in [
        "send",
        "send_file",
        "reply",
        "react",
        "edit",
        "delete",
        "fetch_file",
    ] {
        write_config(home.path(), &config(&format!("telegram.{old}(update)")));
        let (code, report) = validate(home.path());
        assert_eq!(code, Some(1), "{old} is no action now:\n{report}");
        assert!(
            report.contains(&format!(r#"plugin telegram has no action "{old}""#)),
            "the refusal names the action and the plugin as the file imports it:\n{report}"
        );
        // A name with a close match (`send_file` near `send_dice`) gets afkd's `did you mean`;
        // any other gets the alphabetical list.
        assert!(
            report.contains("did you mean")
                || (report.contains("its actions are")
                    && report.contains("answer_callback_query")
                    && report.contains("approve_chat_join_request")),
            "and hints at the actions it has:\n{report}"
        );
    }

    write_config(
        home.path(),
        &config(
            r#"if telegram.send_message(BOT, chat_id="1", text="x") != nil { fail("telegram.send_message") }"#,
        ),
    );
    let (code, report) = validate(home.path());
    assert_eq!(
        code,
        Some(1),
        "send_message gives back a result, not an error:\n{report}"
    );
    assert!(
        report.contains("result[telegram.Message, telegram.Error]"),
        "the refusal names the result send_message gives back:\n{report}"
    );

    write_config(home.path(), &config("$ echo #{update.id}"));
    let (code, report) = validate(home.path());
    assert_eq!(
        code,
        Some(0),
        "the slot without either validates:\n{report}"
    );
}

/// The README's `conf` fences, each with the line its opener sits on.
fn conf_fences(readme: &str) -> Vec<(usize, String)> {
    let mut fences = Vec::new();
    let mut open: Option<(usize, Vec<&str>)> = None;
    for (at, line) in readme.lines().enumerate() {
        match open.as_mut() {
            None if line.trim() == "```conf" => open = Some((at + 1, Vec::new())),
            None => {}
            Some(_) if line.trim() == "```" => {
                let (opened, body) = open.take().expect("open");
                fences.push((opened, body.join("\n") + "\n"));
            }
            Some((_, body)) => body.push(line),
        }
    }
    assert!(open.is_none(), "every conf fence in the README closes");
    fences
}

/// The name of each variable `fence` reads from the environment, each `env.get("NAME")`, in
/// the order it reads them.
fn env_reads(fence: &str) -> Vec<&str> {
    const READ: &str = "env.get(\"";
    fence
        .match_indices(READ)
        .filter_map(|(at, _)| {
            fence[at + READ.len()..]
                .split_once('"')
                .map(|(name, _)| name)
        })
        .collect()
}

/// Every `conf` fence of the README validates against the installed release, each a whole
/// config of its own.
#[test]
fn every_readme_conf_fence_validates() {
    let readme = std::fs::read_to_string(plugin_root().join("README.md")).expect("the README");
    let fences = conf_fences(&readme);
    let openers = readme.lines().filter(|l| l.trim() == "```conf").count();
    assert!(openers >= 3, "the README carries its conf fences");
    assert_eq!(fences.len(), openers, "every conf opener yields a fence");
    assert!(
        fences
            .iter()
            .all(|(_, f)| !f.contains("telegram.Bot{ token: \"")),
        "no fence writes a token into a config"
    );

    // Check that every name a fence reads is set before any fence is validated, so a name the
    // README starts reading fails as itself, not as a load failure.
    let reads: Vec<(usize, &str)> = fences
        .iter()
        .flat_map(|(line, fence)| env_reads(fence).into_iter().map(move |name| (*line, name)))
        .collect();
    assert!(
        !reads.is_empty(),
        "the README's fences read their credentials from the environment"
    );
    let unset: Vec<String> = reads
        .iter()
        .filter(|(_, name)| CONFIG_ENV.iter().all(|(set, _)| set != name))
        .map(|(line, name)| format!("the fence at README line {line} reads {name}"))
        .collect();
    assert!(
        unset.is_empty(),
        "CONFIG_ENV sets every name the README reads, but not:\n{}",
        unset.join("\n")
    );

    let home = installed();
    for (n, (line, fence)) in fences.iter().enumerate() {
        write_config(home.path(), fence);
        let (code, report) = validate(home.path());
        assert_eq!(
            code,
            Some(0),
            "fence {} (README line {line}) validates:\n{fence}\n{report}",
            n + 1
        );
    }
}

/// What the skill leg's run replies through `send_message.py --reply`: wide CJK, an emoji,
/// quotes and several lines.
const NOTE: &str = "計画 ✅ — \"staging\" is green:\n\nall 3 checks passed 🚀";

/// The skill leg's service: its run calls the installed skill's `send_message.py` by path, with the
/// env the run carries and nothing else, the way an agent's Bash tool does.
fn skill_service(home: &Path, base_url: &str, skill: &Path) -> String {
    format!(
        r#"import "afkd"
import "@afkd/telegram"
import "std:int"

NOTE :: "{note}"

ops :: service(telegram) {{
  token    "{TOKEN}"
  chats    "{GROUP}"
  base_url "{base_url}"
  work_dir "{home}"

  on_run proc(run: afkd.Run, bot: telegram.Bot, update: telegram.Update) {{
    m := update.message
    if m != nil {{
      earlier := m.reply_to_message
      if earlier != nil {{
        $ echo #{{int.to_str(m.chat.id)}} #{{earlier.text ?? ""}} > {UPDATE_TXT}
      }}
    }}
    $ python3 {skill}/send_message.py --reply #{{NOTE}} > replied.txt
  }}
}}
"#,
        home = home.display(),
        skill = skill.display(),
        note = NOTE
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n"),
    )
}

/// A run replies to its message through the installed skill on a real daemon: the reply lands
/// in the message's chat as a reply to it, as the bot, verbatim. `afk plugins` lists the
/// skill, and every request conforms.
#[test]
fn skill_leg_a_run_replies_through_the_installed_skill() {
    let home = installed();
    let home = home.path();
    let skill = plugins_root(home).join(NAME).join("skills/telegram");
    let out = run_subcommand_args(home, &["plugins"]);
    let listed = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = listed
        .lines()
        .find(|l| l.starts_with(NAME))
        .unwrap_or_else(|| panic!("afk plugins lists {NAME}:\n{listed}"));
    assert!(
        line.contains("skill telegram"),
        "the skill is supplied:\n{listed}"
    );

    let fake = FakeTelegram::start();
    fake.deliver(recorded(GROUP, MESSAGE));
    write_config(home, &skill_service(home, fake.base_url(), &skill));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home, &[]);
    wait_for(home, &fake, &daemon, "the run replied", || {
        std::fs::read_to_string(home.join("replied.txt")).is_ok_and(|out| out.ends_with('\n'))
    });
    let sent = fake.calls("sendMessage");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].params["text"], NOTE);
    assert_eq!(
        sent[0].params["reply_parameters"],
        json!({"message_id": MESSAGE})
    );
    assert!(sent[0].token_ok, "as the bot the run's env names");
    let replied = read(&home.join("replied.txt"));
    let id: i64 = replied
        .strip_prefix("send_message.py: sent message ")
        .and_then(|rest| rest.strip_suffix(&format!(" to chat {GROUP}\n")))
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("send_message.py names the message it sent: {replied:?}"));
    assert_eq!(read(&home.join(UPDATE_TXT)), update_txt());
    let reply = fake.message(GROUP, id).expect("the reply");
    assert_eq!(reply["text"], NOTE);
    assert_eq!(reply["reply_to_message"]["message_id"], MESSAGE);
    drain(daemon, &fake);
}
