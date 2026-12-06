# `@afkd/telegram`

A **provider** plugin with one trigger kind, [`service(telegram)`](#servicetelegram-updates):
it starts a run on each update a Telegram bot receives with a message from the chats you
list, a text, a file or both, and gives every config the Bot API's own methods as actions:
`telegram.send_message`, `telegram.send_document`, `telegram.set_message_reaction`,
`telegram.edit_message_text`, `telegram.delete_message`, `telegram.get_file` and the rest of
[the actions](#the-actions), each taking the `telegram.Bot` it calls as. It also ships the
`telegram` skill an agent does the same through.

It types **the whole Bot API 10.5**, in Telegram's own terms: every type the Bot API
documents is a struct of the same name, with Telegram's field names, so a run reads
`update.message.chat.id` as Telegram writes it. [The types](#the-types) says how. A message
the bot received and a message it sent are one type, `telegram.Message`, so a run reads the
`message_id` of what `telegram.send_message` gave back as it reads that of the message of the
update the service was passed. See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afk install @afkd/telegram
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-telegram` binary, its `skills/` and the `LICENSE-MIT` and
`LICENSE-APACHE` texts, nothing else. Nothing is compiled on your host, and no Rust
toolchain is needed there. It needs **afkd 0.2.869 or newer**, the afkd its Bot API structs
and enums, which nest and refer to themselves, were checked against; Ada_Case enum words
(`Document`, `Photo`) came with 0.2.755. `afk update @afkd/telegram` moves an installed
copy onto the next release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/telegram/Cargo.toml
$ tools/pack-release telegram /tmp/afkd-release @afkd/telegram/target/release/afkd-telegram
$ afk install /tmp/afkd-release/afkd-telegram
```

The configs below are written in the afk language of **afkd 0.2.704 or newer**, the
first that writes a top-level agent as a block, `agent(claude) { … }`; an older afkd still
runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `telegram`.
This service hands every update with a message in two chats to an agent, which answers
through the skill:

```conf
import "afkd"
import "ai:claude"
import "std:duration"
import "std:env"
import "std:int"
import "@afkd/telegram"

BOT_TOKEN :: env.get("TELEGRAM_BOT_TOKEN") ?? fail("TELEGRAM_BOT_TOKEN is unset")
BOT       :: telegram.Bot{ token: BOT_TOKEN }

helper :: agent(claude) {
  timeout 30m
  skills  "@afkd/telegram/telegram"
}

ops :: service(telegram) {
  token    BOT_TOKEN
  chats    "-1001234567890", "111111111"
  jail     unconfined
  work_dir "/srv/acme/widgets"

  on_claim proc(update: telegram.Update) {
    message := update.message
    if message != nil {
      match telegram.set_message_reaction(
        BOT,
        chat_id="#{int.to_str(message.chat.id)}",
        message_id=message.message_id,
        reaction=[ telegram.ReactionType{ type: Emoji, emoji: "👀" } ],
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_message_reaction: #{e.message}")
      }
    }
  }

  on_run proc(run: afkd.Run, update: telegram.Update) {
    mut quoted := ""
    message := update.message
    if message != nil {
      earlier := message.reply_to_message
      if earlier != nil {
        quoted = earlier.text ?? ""
      }
    }
    match ask helper(
      "Do what the message asks in #{run.scratch_dir}/task/README.md, and answer it with the telegram skill's reply.py. It replies to: #{quoted}",
    ) {
      Ok(_) => { }
      Err(e) => fail("helper: #{e.message}")
    }
  }

  on_done proc(run: afkd.Run, update: telegram.Update, outcome: afkd.Outcome) {
    message := update.message
    if message != nil {
      match telegram.set_message_reaction(
        BOT,
        chat_id="#{int.to_str(message.chat.id)}",
        message_id=message.message_id,
        reaction=[ telegram.ReactionType{ type: Emoji, emoji: "👍" } ],
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_message_reaction: #{e.message}")
      }
    }
  }

  on_fail proc(run: afkd.Run, update: telegram.Update, outcome: afkd.Outcome) {
    message := update.message
    if message != nil {
      match telegram.send_message(
        BOT,
        chat_id="#{int.to_str(message.chat.id)}",
        text="That failed after #{duration.to_str(outcome.duration)}; the run log says why.",
        reply_parameters=telegram.ReplyParameters{ message_id: message.message_id },
      ) {
        Ok(_) => { }
        Err(e) => fail("telegram.send_message: #{e.message}")
      }
    }
  }
}
```

Any other service calls the same actions, as the bot it passes them, the `telegram.Bot` it
writes once and every call takes first:

```conf
import "afkd"
import "std:env"
import "svc:interval"
import "@afkd/telegram"

BOT :: telegram.Bot{ token: env.get("TELEGRAM_BOT_TOKEN") ?? fail("TELEGRAM_BOT_TOKEN is unset") }

nightly :: service(interval) {
  every    24h
  work_dir "/srv/acme/widgets"

  on_run proc(run: afkd.Run) {
    match telegram.send_message(
      BOT,
      chat_id="-1001234567890",
      text="nightly build — ビルド started",
    ) {
      Ok(sent) => {
        $ make nightly
        match telegram.edit_message_text(
          BOT,
          chat_id="-1001234567890",
          message_id=sent.message_id,
          text="nightly build — ビルド done ✓",
        ) {
          Ok(_) => { }
          Err(e) => fail("telegram.edit_message_text: #{e.message}")
        }
        match telegram.send_document(
          BOT,
          chat_id="-1001234567890",
          document="/srv/acme/widgets/build.log",
          caption="the build log",
        ) {
          Ok(_) => { }
          Err(e) => fail("telegram.send_document: #{e.message}")
        }
      }
      Err(e) => fail("telegram.send_message: #{e.message}")
    }
  }
}
```

## `service(telegram)` (updates)

A `service(telegram)` reads its bot's updates and starts one run per update that carries a
message, in the order they arrived. A bot token's updates have one reader — Telegram answers
a second reader with a 409 — so the service is the only thing that reads them: run **one
service per token**, set no webhook beside it, and let the skill read the message from the
run's brief, never from Telegram.

| Setting    | Type        | Default                    |                                                |
|------------|-------------|----------------------------|------------------------------------------------|
| `token`    | `str`       | required                   | the bot's token, as BotFather gave it          |
| `chats`    | `list[str]` | required                   | the chat ids whose messages start a run        |
| `base_url` | `str`       | `https://api.telegram.org` | the Bot API's root, for a local Bot API server |

afkd's own claim keys work as on any claiming service: `every`, the beat, and
`max_attempts`.

**What starts a run.** A message in a chat `chats` lists, with a text, a caption or a file:
a document, a photo, a video, an audio file or a voice note. A message from any other chat,
and one with none of them (a sticker, a member joining), is skipped with one line in the
service log naming its chat and never its text, so a bot anyone can message runs nothing for
a stranger. A group's id is negative, `-1001234567890`; a private chat's is the user's id.

**At most once.** Before a message is handed over, the service confirms it to Telegram, so a
daemon restart never starts a second run for it. If afkd dies between the confirm and the
run, that message is missed: a missed message costs less than an agent acting twice in a
chat.

**The slots.** Each is passed the update as a `telegram.Update`:

| Slot       | When                    | Parameters                                                       |
|------------|-------------------------|------------------------------------------------------------------|
| `on_claim` | before the run          | `update: telegram.Update`                                        |
| `on_run`   | the run                 | `run: afkd.Run, update: telegram.Update`                         |
| `on_done`  | after a run that passed | `run: afkd.Run, update: telegram.Update, outcome: afkd.Outcome`  |
| `on_fail`  | after a run that failed | `run: afkd.Run, update: telegram.Update, outcome: afkd.Outcome`  |

There is no `on_park`: nothing parks an update.

**The update.** `update.id` is Telegram's own `update_id` as a string (`870000003`) and
`update.key` is `telegram:<bot id>/<update_id>`, the bot id being the digits of the token
before its `:`. The rest is the update as Telegram sends it, `telegram.Update` of Bot API
10.5: `update.update_id`, and one optional field for each kind of update, of which a
`service(telegram)` claims the ones with a `message`. So `update.message` is a
`telegram.Message?`. A run reads the chat and the text of the message it replies to straight
off the update, `message.chat.id` and `earlier.text ?? ""`. `update.message` and a message's
`reply_to_message` are `Message?`, and an integer is written to a string with `int.to_str`,
so a slot copies each into a local and checks it for `nil`:

```conf
import "afkd"
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {
  token    "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats    "-1001234567890"
  work_dir "/srv/acme/widgets"

  on_run proc(run: afkd.Run, update: telegram.Update) {
    message := update.message
    if message != nil {
      chat := "#{int.to_str(message.chat.id)}"
      earlier := message.reply_to_message
      if earlier != nil {
        $ echo #{chat} #{update.key} #{earlier.text ?? ""}
      }
    }
  }
}
```

An action takes plain values, not a `Message?`, so a slot unwraps `update.message` first,
through a `nil` check, and passes the `chat.id` and the `message_id` it reads off it, as the
first example does for `telegram.set_message_reaction`.

A field Telegram leaves out of a message is `nil`, so `message.text` is `str?` and
`message.photo` a `list[telegram.PhotoSize]?`. A message with a photo lists its sizes there,
and the last is the largest: `telegram.get_file(BOT, file_id=size.file_id)` gives the `File`
of one, and `telegram.download_file(BOT, file.file_path, to)` fetches it.

**What a run gets.** The run's thread is `telegram:<chat>`, so an agent with
`session=.per_item` carries a chat's conversation on. Its brief, `task/README.md`, holds who sent
the message, in which chat, when, what it replies to, its text, and a line per file with its
kind, name, size and file id.

The files the message carries — its document, the largest size of its photo, its video, audio
and voice note — are downloaded into `task/` before the run starts, byte for byte, and the
brief links each by its relative path: a photo embedded, `![photo.jpg](<photo.jpg>)`, any other
file linked, `[report.pdf](<report.pdf>)`, the file id kept on its line. A file is named as
Telegram names it, else `photo.jpg`, `video.mp4`, `audio.mp3`, `voice.ogg` or `document`, and
is never `README.md`. A file is not downloaded when it is over the 20 MB Telegram hands a bot,
when Telegram refuses it, or when afkd gave the plugin no directory of its own to keep it in
(`state_dir`): the service log says which and why, the message is handed over all the same, and
the brief lists the file by its id alone, which `get_file` takes. The downloaded files are
kept in the plugin's own directory, under `task-files/`, so afkd copies them in again on every
attempt, and are deleted when the run is finished or afkd hands the message back.

Its env holds what the skill reads:

| Variable              |                       |
|-----------------------|-----------------------|
| `TELEGRAM_BOT_TOKEN`  | the service's `token` |
| `TELEGRAM_API_URL`    | the Bot API's root    |
| `TELEGRAM_CHAT_ID`    | the message's chat    |
| `TELEGRAM_MESSAGE_ID` | the message's id      |

**When Telegram refuses.** A token Telegram refuses (401), and a second reader or a webhook
(409), end the service, saying why in its log: no later beat can fix either. A rate limit or
a Telegram out of reach is a quiet beat, said in the log, and the next beat tries again.

## How the Bot API maps

The plugin covers the whole Telegram Bot API in Telegram's own terms. These rules hold for
every release that completes it:

- **The version.** The plugin follows the Bot API 10.5. A copy of
  <https://core.telegram.org/bots/api> of that version is kept in the repository, and a
  generator reads it and writes the manifest's types, enums and actions, so a later Bot API
  version is a regenerate and a diff.
- **The bot.** `telegram.Bot { token, base_url }` is a struct, its `token` secret and its
  `base_url` defaulting to `https://api.telegram.org`, and every action takes it first, so
  one config speaks as several bots. The plugin's settings file holds no token.
- **Methods.** Every Bot API method is an action named the method in lower_snake
  (`sendMessage` is `telegram.send_message`, `getChatMember` is `telegram.get_chat_member`).
  After `bot`, every parameter is Telegram's, by Telegram's name, named-only, the ones
  Telegram requires required: `telegram.send_message(bot, chat_id="#{int.to_str(message.chat.id)}",
  text="klart")`. The action returns what Telegram's `result` is: an object its type, `Array
  of X` a `list[X]`, `True` nothing, and a result that is an object or `True` the object's
  `T?`.
- **Types.** `Update` is the handle a `service(telegram)` claims, and `get_updates` returns a
  `list[Update]` of it. Every other Bot API type is a `[[struct]]` of Telegram's name with
  Telegram's fields by Telegram's names; an Optional field is `T?`, `Integer` is `int`,
  `Float` `float`, `Boolean` and `True` `bool`, `String` `str`, `Array of X` `list[X]`, `Array
  of Array of X` `list[list[X]]`. `Integer or String` (a `chat_id`) is `str`. A type Telegram
  gives no fields (`ForumTopicClosed`, `VideoChatStarted`, `CallbackGame`, `DisabledButton`)
  is no struct: a field of it is `bool?`, `true` when Telegram sends it.
- **Kinds of one type.** A type Telegram writes as one of several (`ChatMember`,
  `MessageOrigin`, `ReactionType`, `BotCommandScope`, `InputMedia`, `InlineQueryResult`,
  `MaybeInaccessibleMessage`) is one struct of that name with every kind's fields, optional
  where not every kind has them, and the field Telegram tells its kinds apart by (`type`,
  `status` on `ChatMember`, `source` on `ChatBoostSource` and `PassportElementError`) an enum
  of their values; where Telegram has no such field, none is added. Each kind keeps its own
  struct too (`ChatMemberAdministrator`, `InputMediaPhoto`), since Telegram also types
  fields and parameters with one kind alone. A parameter or field Telegram types as one of
  several objects with no such name (`reply_markup`), or a field whose type differs between
  kinds (`OwnedGift.gift`, a `Gift` or a `UniqueGift`), is one struct named for the type and
  the field, or the method and the parameter (`OwnedGiftGift`), or for the field alone where
  the same set recurs under that name (`ReplyMarkup`), with every one of the objects' fields.
- **Fixed words.** A `String` Telegram lists the values of (a chat's `type`, `parse_mode`,
  `allowed_updates`) is an enum, named for its type and field where Telegram gives it no name
  (`ChatType`, `MessageEntityType`, `ParseMode`, `UpdateType`), its members Telegram's values
  in Ada_Case (`private` is `Private`, `edited_message` `Edited_Message`, `MarkdownV2`
  `Markdown_V2`, `HTML` `Html`), sent to Telegram as Telegram writes them. A set whose values
  do not each give one Ada_Case member (emoji, `a`/`A`/`1`, values holding a `/`) stays
  `str`. An enum Telegram sends to the bot has an `Unknown` member, which a value newer than
  the plugin's Bot API version reads as, so a new value never fails a run.
- **Files.** A plain `InputFile` is an absolute path, uploaded as multipart. An `InputFile or
  String` is a `str`: an absolute path is uploaded, anything else is sent as a file id or a
  URL. A path in a field Telegram fills with `attach://` (`InputMedia`, `InputPaidMedia`,
  `InputProfilePhoto`, `InputStoryContent`, `InputSticker`) is uploaded as `attach://`.
  `telegram.download_file(bot, file_path, to)` fetches the bytes a `File`'s `file_path` names
  to the path `to`, beside `get_file`.
- **Failure.** A call Telegram refuses is the call's `.err`, its `message` holding Telegram's
  `error_code` and `description`, and a 429 is waited out while its `retry_after` fits what is
  left of the call's budget.
- **Done in full.** A test reads the kept page and fails naming every method, type, field and
  parameter the manifest does not have by these rules, but those listed in
  `bot-api-pending.txt` beside the page. Each release removes its methods from that list, and
  the last one deletes the file.

**This release** makes the first seventeen methods actions by these rules, [the actions](#the-actions)
below, and drops what they replace: the seven hand-written actions (`send`, `send_file`,
`reply`, `react`, `edit`, `delete`, `fetch_file`, which cut a long text, took a
`telegram.Message` and read the bot from a settings file) and the plugin's `[config]` token and
`base_url`. A call is made as the `telegram.Bot` it passes, and the rest of the methods are
still pending.

## The types

Every type of Bot API 10.5 is declared in the manifest, and the plugin's code does not name
one: `afkd-plugin.toml` holds, between `# @bot-api begin` and `# @bot-api end`, a struct or
enum for each type, written by `tools/@afkd/telegram/gen-bot-api.py` from the page it keeps at
`@afkd/telegram/bot-api/bot-api-10.5.html`, and `src/bot_api.json`, which the binary shapes
Telegram's JSON by, is written beside it. A later Bot API is a new page, a run of the
generator and a diff:

```console
$ python3 -I tools/@afkd/telegram/gen-bot-api.py [--check | --methods]
```

The rules, which the generator holds to:

- **Names are Telegram's.** A struct is the type's name and a field the field's, as the
  Bot API writes them. A field named for one of afkd's keywords, or not lower_snake, fails the
  generator, naming it.
- **Scalars.** `Integer` is `int`, `Float` `float`, `Boolean` and `True` `bool`, `String`
  `str`. `Integer or String` and `InputFile or String` are `str`, and so is a plain
  `InputFile`, which is no struct. `Array of X` is `list[X]`.
- **Optional is `T?`.** A field whose description starts "Optional." is `T?`, `nil` when
  Telegram leaves it out.
- **A type with no fields** is no struct, and a field of it is `bool?`: `true` when Telegram
  sent it, `nil` otherwise.
- **A type that is one of several kinds** (`ChatMember`, `MessageOrigin`) is one struct of
  its name that holds every kind's fields, optional where not every kind has them, and each
  kind keeps its struct too. The field Telegram tells kinds apart by (`type`, `status`,
  `source`) is an enum of the words the kinds give it.
- **Enums.** A `String` whose description quotes two or more words, each of which makes its
  own Ada_Case member, is an enum of them (`Supergroup`, `Text_Link`). A word Telegram sends
  that the enum lacks reads as `Unknown`, so a newer Bot API never fails a run.
- **`RichText`** is sent as a string, an array of itself or an object. The struct holds the
  object's fields; a string or an array reads as that struct with `type` `Unknown` and every
  other field `nil`, so its text is not kept.

A reply that cannot be read as its type — a field Telegram marks required and leaves out —
is refused naming its path (`message.chat.id is missing`), not passed on half read.

`tests/bot-api-complete.rs` reads the page by a scan of its own and holds the manifest to its
own copy of the rules above: it fails naming every type, kind, field, field type, enum and
enum member the manifest lacks or types otherwise. A method is done when the manifest has an
action named for it in lower_snake (`send_message`) that takes `bot` first, then every
parameter Telegram's, and gives back what the page's result sentences say (`Message`,
`list[Update]`, nothing for `True`, `Message?` for a message or `True`); any other method
must be a line of `@afkd/telegram/bot-api/bot-api-pending.txt`, which holds the methods this
release leaves for a later one. The test fails on a pending name the page lacks and on one
the manifest already has, so a
method is done or owed and never lost. A second test runs the generator's `--check` against
the kept page. The page is a test input and does not ship: `tools/pack-release` packs the
manifest, the binary, the skill and the licences, and nothing else.

## The actions

Every action is one call any service makes from any slot, as the `telegram.Bot` it passes
first. Seventeen are Bot API methods, by [the rules above](#how-the-bot-api-maps), and one is
the plugin's own. After `bot`, a parameter is Telegram's, by Telegram's name and named-only
(`chat_id="-1001234567890"`, `text="klart"`), the ones Telegram requires required; a chat is
its id as a string, or `@channel` for a public channel.

| Action                | Method           | Gives back                           |
|-----------------------|------------------|--------------------------------------|
| `get_me`              | `getMe`          | `result[BotFullInfo, Error]`         |
| `log_out`             | `logOut`         | `result[nil, Error]`                 |
| `close`               | `close`          | `result[nil, Error]`                 |
| `get_file`            | `getFile`        | `result[File, Error]`                |
| `get_updates`         | `getUpdates`     | `result[list[Update], Error]`        |
| `set_webhook`         | `setWebhook`     | `result[nil, Error]`                 |
| `delete_webhook`      | `deleteWebhook`  | `result[nil, Error]`                 |
| `get_webhook_info`    | `getWebhookInfo` | `result[WebhookInfo, Error]`         |
| `send_message`        | `sendMessage`    | `result[Message, Error]`             |
| `send_photo`          | `sendPhoto`      | `result[Message, Error]`             |
| `send_audio`          | `sendAudio`      | `result[Message, Error]`             |
| `send_document`       | `sendDocument`   | `result[Message, Error]`             |
| `send_video`          | `sendVideo`      | `result[Message, Error]`             |
| `send_voice`          | `sendVoice`      | `result[Message, Error]`             |
| `set_message_reaction`| `setMessageReaction` | `result[nil, Error]`             |
| `edit_message_text`   | `editMessageText`| `result[Message?, Error]`            |
| `delete_message`      | `deleteMessage`  | `result[nil, Error]`                 |
| `download_file`       | (the file's bytes) | `result[nil, Error]`               |

- **The values are Telegram's.** `parse_mode` and `allowed_updates` are enums, written by
  their Ada_Case member (`Markdown_V2`, `Message`) and sent as Telegram's word
  (`MarkdownV2`, `message`). A struct parameter (`reply_parameters`, `link_preview_options`,
  `reply_markup`) goes with the fields written and none else, a list (`entities`, `reaction`)
  item by item, so `reply_parameters=telegram.ReplyParameters{ message_id: message.message_id }`
  sends `{"message_id": …}` and nothing more. A type Telegram gives no fields is `true`, sent
  as `{}`.
- **A file is a path, a file id or a URL.** In `photo`, `audio`, `document`, `video`, `voice`
  and the thumbnails and covers beside them, an absolute path is read and uploaded as
  multipart under its own name, its bytes as they are; anything else is sent as it is, as a
  file id Telegram holds or a URL Telegram fetches, in a plain JSON body. A `certificate` is
  always a path. A path that is relative, not there or not a file is refused before anything
  is sent. Telegram's own caps hold, and its refusal of a file over them, of a caption over
  1024 or a text over 4096 UTF-16 units, is the error: the plugin neither cuts nor checks.
- **`get_updates`** gives each update as an `Update` handle, the shape a `service(telegram)`
  claims. A bot's updates have one reader, so it is for a bot no service reads: Telegram
  answers a second reader, or one while a webhook is set, with a 409.
- **`set_message_reaction`** sets the bot's reaction to the message, `reaction=[]` or none
  takes it off. Only Telegram's own reaction emoji work — 👍 👌 👀 🔥 🎉 ❤ among them, ✅ not
  — and Telegram's refusal of any other, `REACTION_INVALID`, is the error.
- **`edit_message_text`** gives back the edited message, or `nil` when Telegram answers `True`
  for a message edited by its `inline_message_id`.
- **`download_file(bot, file_path, to)`** writes the bytes a `File`'s `file_path` names, from
  `get_file`, to the absolute path `to`, whose directory must exist. Telegram hands a bot
  files of up to 20 MB, and refuses a larger one.

**Nothing is queued.** Every action is done at once or refused, and a Telegram out of reach
is an error. A call Telegram refuses is an error that says `Telegram refused it (error_code
400): Bad Request: chat not found`, its code and its description. A 429 is waited out while
its wait fits the call's 45 seconds, and is an error naming the wait otherwise.

**The bot.** A call is made as the `telegram.Bot` it passes, with a token that is not empty,
by a `service(telegram)` or any other service, and a service reading one bot can call as
another. The plugin keeps no settings of its own, and no settings file.

## Name the skill

The `telegram` skill gives an agent the calls it needs, one script each: `reply.py`,
`react.py`, `send.py`, `send_file.py`, `edit.py`, `delete.py` and `fetch_file.py`. Name it in
the agent's `skills`, as `@afkd/telegram/telegram`. The scripts read the env a
`service(telegram)` run carries, so an agent replies to and reacts on the message it was
handed with no argument but its text; a run of any other service sets the four variables in
its `env`. The scripts are the skill's own, and keep their own rules: they split a long
text, which the actions do not, print the id of every message they send for a later
`edit.py` or `delete.py`, and wait out a 429 for the time Telegram asks, five tries in all.
The skill reads no message: the run's brief holds the one it works.

## How it is tested

```console
$ cd @afkd/telegram && cargo test --locked
```

The plugin's own suite never reaches Telegram. Its wire suite speaks to the built binary as
afkd does, and its skill suite runs each script with `python3`, both against a loopback fake
Bot API (`tests/common/fake.rs`) whose answers are the Bot API's own objects, transcribed
into `tests/fixtures/` from the documentation, with each request's values filled in. The fake
holds every request to the methods and parameters the Bot API documents, and answers as
Telegram does where Telegram checks a value: an unknown reaction emoji, an edit of a message
with no text, a file too big to fetch, a webhook that is not https, a `getUpdates` while a
webhook is set. The wire suite calls every action as afkd does, with the required parameters
and every kind of optional (an enum, a struct, a list, a file path), and holds the fake's
record of the method and the body to what was sent, and the reply to what Telegram answered.

The drift gate under `drift/@afkd/telegram` installs the packed release through
the `afk` first on `PATH` and runs the daemon `afkd` against the same fake.
