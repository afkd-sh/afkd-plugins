# `@afkd/telegram`

A **provider** plugin with one trigger kind, [`service(telegram)`](#servicetelegram-updates):
it starts a run on each update a Telegram bot receives, of every kind of update the Bot API
has — a message, an edited message, a channel post, a button pressed, a reaction, a poll
answer, an inline query, a member joining — from the chats and senders you list, and gives
every config the Bot API's own methods as actions: `telegram.send_message`,
`telegram.send_document`, `telegram.set_message_reaction`, `telegram.edit_message_text`,
`telegram.answer_callback_query`, `telegram.edit_message_reply_markup`,
`telegram.delete_message`, `telegram.get_file` and the rest of [the actions](#the-actions),
each taking the `telegram.Bot` it calls as. It also ships the `telegram` skill an agent does
the same through.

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

The configs below are written in the afk language of **afkd 0.2.875 or newer**, which lets a
slot head leave its parameters' types to its kind, `on_done proc(run, bot, update, outcome)`;
an older afkd still runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `telegram`.
This service hands every update with a message in two chats to an agent, which answers
through the skill. Each slot is passed the service's own `bot: telegram.Bot`, which its
calls are made as:

```conf
import "ai:claude"
import "std:duration"
import "std:env"
import "std:int"
import "@afkd/telegram"

BOT_TOKEN :: env.get("TELEGRAM_BOT_TOKEN") ?? fail("TELEGRAM_BOT_TOKEN is unset")

helper :: agent(claude) {
  timeout 30m
  skills  "@afkd/telegram/telegram"
}

ops :: service(telegram) {
  token           BOT_TOKEN
  chats           "-1001234567890", "111111111"
  allowed_updates Message, Edited_Message
  jail            unconfined
  work_dir        "/srv/acme/widgets"

  on_claim proc(bot, update) {
    message := update.message
    if message != nil {
      match telegram.set_message_reaction(
        bot,
        chat_id="#{int.to_str(message.chat.id)}",
        message_id=message.message_id,
        reaction=[ telegram.ReactionType{ type: Emoji, emoji: "👀" } ],
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_message_reaction: #{e.message}")
      }
    }
  }

  on_run proc(run, bot, update) {
    mut quoted := ""
    message := update.message
    if message != nil {
      earlier := message.reply_to_message
      if earlier != nil {
        quoted = earlier.text ?? ""
      }
    }
    match ask helper(
      "Do what the message asks in #{run.scratch_dir}/task/README.md, and answer it with the telegram skill's send_message.py --reply. It replies to: #{quoted}",
    ) {
      Ok(_) => { }
      Err(e) => fail("helper: #{e.message}")
    }
  }

  on_done proc(run, bot, update, outcome) {
    message := update.message
    if message != nil {
      match telegram.set_message_reaction(
        bot,
        chat_id="#{int.to_str(message.chat.id)}",
        message_id=message.message_id,
        reaction=[ telegram.ReactionType{ type: Emoji, emoji: "👍" } ],
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_message_reaction: #{e.message}")
      }
    }
  }

  on_fail proc(run, bot, update, outcome) {
    message := update.message
    if message != nil {
      match telegram.send_message(
        bot,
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
import "std:env"
import "svc:interval"
import "@afkd/telegram"

BOT :: telegram.Bot{ token: env.get("TELEGRAM_BOT_TOKEN") ?? fail("TELEGRAM_BOT_TOKEN is unset") }

nightly :: service(interval) {
  every    24h
  work_dir "/srv/acme/widgets"

  on_run proc(run) {
    match telegram.send_chat_action(BOT, chat_id="-1001234567890", action="typing") {
      Ok() => { }
      Err(e) => fail("telegram.send_chat_action: #{e.message}")
    }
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

A media group is an album of two to ten photos, videos, documents or audios. Each item's
`media` is a path on disk, which the plugin uploads, or a file id or a URL, which it sends as
it is, so one album can mix the two:

```conf
import "std:env"
import "std:int"
import "svc:interval"
import "@afkd/telegram"

BOT :: telegram.Bot{ token: env.get("TELEGRAM_BOT_TOKEN") ?? fail("TELEGRAM_BOT_TOKEN is unset") }

report :: service(interval) {
  every    24h
  work_dir "/srv/acme/widgets"

  on_run proc(run) {
    match telegram.send_media_group(
      BOT,
      chat_id="-1001234567890",
      media=[
        telegram.SendMediaGroupMedia{
          type: Photo,
          media: "/srv/acme/widgets/screenshot.png",
          caption: "the build, 監視 ✓",
        },
        telegram.SendMediaGroupMedia{ type: Video, media: "BAACAgQAAxkBAAISbmcvRun" },
      ],
    ) {
      Ok(sent) => {
        for message in sent {
          $ echo #{int.to_str(message.message_id)}
        }
      }
      Err(e) => fail("telegram.send_media_group: #{e.message}")
    }
  }
}
```

## `service(telegram)` (updates)

A `service(telegram)` reads its bot's updates and starts one run per update of a kind it asks
for, in the order they arrived: a message, but also an edited message, a channel post, a
button pressed under a message, a reaction, a poll answer, an inline query, a member joining
or any other kind of `Update` the Bot API has. A bot token's updates have one reader —
Telegram answers a second reader with a 409 — so the service is the only thing that reads
them: run **one service per token**, set no webhook beside it, and let the skill read the
update from the run's brief, never from Telegram.

| Setting           | Type               | Default                    |                                                                                          |
|-------------------|--------------------|----------------------------|------------------------------------------------------------------------------------------|
| `token`           | `str`              | required                   | the bot's token, as BotFather gave it                                                    |
| `chats`           | `list[str]`        | required                   | the ids of the chats and senders whose updates start a run                               |
| `allowed_updates` | `list[UpdateType]` | `[]`                       | the kinds of update to take; `[]` is Telegram's default, every kind but `chat_member`, `message_reaction` and `message_reaction_count` |
| `base_url`        | `str`              | `https://api.telegram.org` | the Bot API's root, for a local Bot API server                                           |

`allowed_updates` is written by the Ada_Case member of each kind, `Message`,
`Callback_Query`, `Message_Reaction`, and sent to Telegram's `getUpdates` as Telegram's words
(`message`, `callback_query`, `message_reaction`); left out, the service sends `[]` and gets
Telegram's default. A word that is no kind of update, or `Unknown`, refuses the service,
naming it. `chat_member`, `message_reaction` and `message_reaction_count` reach the service
only when `allowed_updates` lists them.

afkd's own claim keys work as on any claiming service: `every`, the beat, and
`max_attempts`.

**What starts a run.** An update of a kind `allowed_updates` asks for, from a chat or a
sender `chats` lists. What `chats` is held against is the one id the kind has: **the chat**
where the kind has one — a `callback_query` by the chat of the message its button is under —
and else **the sender**, the `from` or the `user` (an inline query, a poll answer, a
pre-checkout query). An update with neither, a `poll`, is always taken, since nobody sent it.
An update from a chat or a sender `chats` does not list is skipped with one line in the
service log naming its kind, its `update_id` and that id, never its content, so a bot anyone
can message runs nothing for a stranger. A group's id is negative, `-1001234567890`; a
private chat's, and a user's, is the user's id. The service takes the update as it is: a
sticker or a member joining in a listed chat starts a run, and `allowed_updates` is the
filter of what kinds. An update of a kind newer than this plugin's Bot API, which Telegram
sends in its default, is taken like a `poll`.

| Update kind                                                                                  | Decided against `chats` by      | Thread             | `TELEGRAM_CHAT_ID`, `TELEGRAM_MESSAGE_ID`           | The brief |
|----------------------------------------------------------------------------------------------|---------------------------------|--------------------|------------------------------------------------------|-----------|
| `message`, `edited_message`, `channel_post`, `edited_channel_post`, `business_message`, `edited_business_message`, `guest_message` | the chat, `chat.id` | `telegram:<chat>`  | the chat, the message's `message_id`                 | the message's: sender, time, reply, text and files |
| `message_reaction`                                                                           | the chat, `chat.id`             | `telegram:<chat>`  | the chat, the message's `message_id`                 | the update's fields |
| `message_reaction_count`, `deleted_business_messages`, `my_chat_member`, `chat_member`, `chat_join_request`, `chat_boost`, `removed_chat_boost`, `stopped_message_generation` | the chat, `chat.id` | `telegram:<chat>`  | the chat                                             | the update's fields |
| `callback_query`                                                                             | the message's chat, `message.chat.id`, else the sender, `from.id` (a button under an inline message has no chat) | `telegram:<chat or sender>` | that id, `message.message_id` where there is a message | the update's fields |
| `widget_query`                                                                               | `chat.id`, else `from.id`       | `telegram:<chat or sender>` | that id                                 | the update's fields |
| `poll_answer`                                                                                | `voter_chat.id`, else `user.id` | `telegram:<chat or sender>` | that id                                 | the update's fields |
| `inline_query`, `chosen_inline_result`, `shared_widget_query`, `shipping_query`, `pre_checkout_query`, `purchased_paid_media` | the sender, `from.id` | `telegram:<sender>` | the sender                                           | the update's fields |
| `business_connection`, `managed_bot`, `subscription`                                         | the sender, `user.id`           | `telegram:<sender>` | the sender                                           | the update's fields |
| `poll`                                                                                       | neither: always taken           | `telegram:<bot id>` | neither                                              | the update's fields |

**At most once.** Before an update is handed over, the service confirms it to Telegram, so a
daemon restart never starts a second run for it. If afkd dies between the confirm and the
run, that update is missed: a missed update costs less than an agent acting twice in a
chat.

**The slots.** Each is passed the service's `bot: telegram.Bot` and the update as a
`telegram.Update`:

| Slot       | When                    | Parameters                                                                       |
|------------|-------------------------|----------------------------------------------------------------------------------|
| `on_claim` | before the run          | `bot: telegram.Bot, update: telegram.Update`                                     |
| `on_run`   | the run                 | `run: afkd.Run, bot: telegram.Bot, update: telegram.Update`                      |
| `on_done`  | after a run that passed | `run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome` |
| `on_fail`  | after a run that failed | `run: afkd.Run, bot: telegram.Bot, update: telegram.Update, outcome: afkd.Outcome` |

There is no `on_park`: nothing parks an update. `bot` is the `telegram.Bot` built from the
service's own `token` and `base_url`, so a slot calls any action as `bot` without writing the
token a second time.

**The update.** `update.id` is Telegram's own `update_id` as a string (`870000003`) and
`update.key` is `telegram:<bot id>/<update_id>`, the bot id being the digits of the token
before its `:`. The rest is the update as Telegram sends it, `telegram.Update` of Bot API
10.5: `update.update_id`, and one optional field for each kind of update, only the one of the
update's own kind set. So `update.message` is a `telegram.Message?`, `update.callback_query` a
`telegram.CallbackQuery?`, `update.message_reaction` a `telegram.MessageReactionUpdated?`, and
a run reads the field of the kind it asked for straight off the update. A message's
`reply_to_message` is `Message?` too, and an integer is written to a string with `int.to_str`,
so a slot copies each into a local and checks it for `nil`:

```conf
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {
  token    "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats    "-1001234567890"
  work_dir "/srv/acme/widgets"

  on_run proc(run, bot, update) {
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

A button pressed under a message the bot sent is a `callback_query`, which a service takes by
writing `Callback_Query` in `allowed_updates`. Its `data` is the `callback_data` of the button,
and its `message` the message the button is under. A run answers the query by its `id` with
`telegram.answer_callback_query`, which stops the spinner on the button, and a message it sends
carries its own buttons in `reply_markup`:

```conf
import "std:int"
import "@afkd/telegram"

ops :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "-1001234567890"
  allowed_updates Callback_Query
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    pressed := update.callback_query
    if pressed != nil {
      match telegram.answer_callback_query(bot, callback_query_id=pressed.id, text="Got it") {
        Ok() => { }
        Err(e) => fail("telegram.answer_callback_query: #{e.message}")
      }
      message := pressed.message
      if message != nil {
        match telegram.send_message(
          bot,
          chat_id="#{int.to_str(message.chat.id)}",
          text="#{pressed.from.first_name} chose #{pressed.data ?? ""}",
          reply_parameters=telegram.ReplyParameters{ message_id: message.message_id },
          reply_markup=telegram.ReplyMarkup{
            inline_keyboard: [
              [
                telegram.InlineKeyboardButton{ text: "Undo", callback_data: "undo" },
                telegram.InlineKeyboardButton{ text: "Keep", callback_data: "keep" },
              ],
              [ telegram.InlineKeyboardButton{ text: "Log", url: "https://example.com/log" } ],
            ],
          },
        ) {
          Ok(_) => { }
          Err(e) => fail("telegram.send_message: #{e.message}")
        }
      }
    }
  }
}
```

A rich message is written in one of `html`, `markdown` or `blocks`, and a game is sent by its
short name. A button under a game sends a `callback_query` whose `game_short_name` is set, and
the run then sets the player's score on the game's message, with `force=true` so a second
press does not fail as `BOT_SCORE_NOT_MODIFIED`, and reads the table back. The
`chat_id` of `set_game_score` and `get_game_high_scores` is an `int`, as Telegram writes it:

```conf
import "std:int"
import "@afkd/telegram"

arcade :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "-1001234567890"
  allowed_updates Message, Callback_Query
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    message := update.message
    if message != nil {
      chat := "#{int.to_str(message.chat.id)}"
      match telegram.send_rich_message(
        bot,
        chat_id=chat,
        rich_message=telegram.InputRichMessage{
          html: "<h1>Release notes</h1><p>The <b>build</b> is green.</p>",
        },
      ) {
        Ok(_) => { }
        Err(e) => fail("telegram.send_rich_message: #{e.message}")
      }
      match telegram.send_game(bot, chat_id=chat, game_short_name="lumberjack") {
        Ok(_) => { }
        Err(e) => fail("telegram.send_game: #{e.message}")
      }
    }
    pressed := update.callback_query
    if pressed != nil {
      under := pressed.message
      if under != nil {
        match telegram.set_game_score(
          bot,
          user_id=pressed.from.id,
          score=120,
          force=true,
          chat_id=under.chat.id,
          message_id=under.message_id,
        ) {
          Ok(_) => { }
          Err(e) => fail("telegram.set_game_score: #{e.message}")
        }
        match telegram.get_game_high_scores(
          bot,
          user_id=pressed.from.id,
          chat_id=under.chat.id,
          message_id=under.message_id,
        ) {
          Ok(rows) => {
            for row in rows {
              $ echo #{int.to_str(row.position)} #{row.user.first_name} #{int.to_str(row.score)}
            }
          }
          Err(e) => fail("telegram.get_game_high_scores: #{e.message}")
        }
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
and the last is the largest: `telegram.get_file(bot, file_id=size.file_id)` gives the `File`
of one, and `telegram.download_file(bot, file.file_path, to)` fetches it.

**What a run gets.** The run's thread is `telegram:<chat>` — the chat, else the sender, as the
table says, and `telegram:<bot id>` for an update with neither — so an agent with
`session=.per_item` carries a chat's conversation on. Its brief, `task/README.md`, is the
update written out:

- **A message of any kind that carries one** (`message`, `edited_message`, `channel_post`, …)
  has the brief of a message: the heading `# Telegram message 4711 in chat -1001234567890
  (Drift 🚀)`, which names the kind where it is not `message` (`# Telegram edited_message 4711
  in chat …`), who sent it, when, what it replies to, its text, and a line per file with its
  kind, name, size and file id.
- **Any other kind** has the heading `# Telegram <kind> update <update_id>`, then a `Chat:`
  and a `From: user <id>` line for the chat and the sender it is placed by, where it has them,
  then one `field: value` line for each field the kind's object has, in the order the Bot API
  lists them, a scalar as it is and an object or a list as compact JSON. A field Telegram left
  out has no line. A `callback_query` of a button under a message of the group reads (its
  `message` line is cut short here):

  ```text
  # Telegram callback_query update 870000011

  Chat: -1001234567890
  From: user 111111111

  id: 4382918347561029384
  from: {"first_name":"Anna","id":111111111,"is_bot":false,"language_code":"sv","last_name":"Lindqvist","username":"annal"}
  message: {"chat":{"id":-1001234567890,"title":"Drift 🚀","type":"supergroup"},"date":1794218700,"message_id":4715,…}
  chat_instance: -5834012345678901234
  data: deploy:yes
  ```

The files a message carries — its document, the largest size of its photo, its video, audio
and voice note — are downloaded into `task/` before the run starts, byte for byte, and the
brief links each by its relative path: a photo embedded, `![photo.jpg](<photo.jpg>)`, any other
file linked, `[report.pdf](<report.pdf>)`, the file id kept on its line. A file is named as
Telegram names it, else `photo.jpg`, `video.mp4`, `audio.mp3`, `voice.ogg` or `document`, and
is never `README.md`. A file is not downloaded when it is over the 20 MB Telegram hands a bot,
when Telegram refuses it, or when afkd gave the plugin no directory of its own to keep it in
(`state_dir`): the service log says which and why, the update is handed over all the same, and
the brief lists the file by its id alone, which `get_file` takes. The downloaded files are
kept in the plugin's own directory, under `task-files/`, so afkd copies them in again on every
attempt, and are deleted when the run is finished or afkd hands the update back. No other kind
of update has a file downloaded.

Its env holds what the skill reads:

| Variable              |                                                                          |
|-----------------------|--------------------------------------------------------------------------|
| `TELEGRAM_BOT_TOKEN`  | the service's `token`                                                    |
| `TELEGRAM_API_URL`    | the Bot API's root                                                       |
| `TELEGRAM_CHAT_ID`    | the chat the update is placed by, else its sender; left out for a `poll`  |
| `TELEGRAM_MESSAGE_ID` | the id of the message the update is about, for the kinds the table names; left out otherwise |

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
  of X` a `list[X]`, `True` nothing, a result Telegram writes as `String` (the link
  `exportChatInviteLink` returns) a `str`, a result Telegram writes as `Integer`
  (`getChatMemberCount`'s count) an `int`, and a result that is an object or `True` the
  object's `T?`.
- **The service's updates and its `bot`.** A `service(telegram)` takes the updates of every
  kind the `Update` has, each as the handle itself: its `allowed_updates` is a
  `list[UpdateType]`, sent to `getUpdates` as Telegram's words (`[]` when left out, Telegram's
  default), `chats` holds an update against the field that decides for its kind, which is
  its chat where it has one, else its sender, and a `poll` neither ([the table](#servicetelegram-updates)
  says which field for each kind), and the run's brief writes the kind's own fields. Every
  slot is passed `bot: telegram.Bot`, built from the service's `token` and `base_url`, between
  the `run` and the `update`, so a slot calls an action as `bot`.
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
  `InputProfilePhoto`, `InputStoryContent`, `InputSticker`, and a media group's, paid media's
  and a poll's items) is uploaded as a part and sent as `attach://file<n>`.
  `telegram.download_file(bot, file_path, to)` fetches the bytes a `File`'s `file_path` names
  to the path `to`, beside `get_file`.
- **Failure.** A call Telegram refuses is the call's `.err`, its `message` holding Telegram's
  `error_code` and `description`, and a 429 is waited out while its `retry_after` fits what is
  left of the call's budget.
- **Done in full.** A test reads the kept page and fails naming every method, type, field and
  parameter the manifest does not have by these rules. It owes no method: every one of the
  194 is an action.

**This release, 0.17.0,** makes the last six methods actions: `send_rich_message`,
`send_rich_message_draft`, `set_passport_data_errors`, `send_game`, `set_game_score` and
`get_game_high_scores`, and so completes the Bot API 10.5. `send_rich_message` and `send_game`
give the `Message`, `get_game_high_scores` a `list[GameHighScore]` and `set_game_score` a
`Message?`, `nil` for a message edited by its `inline_message_id`; `send_rich_message_draft`
and `set_passport_data_errors` give nothing. The rules need no new case. The `chat_id` of
`send_rich_message_draft`, `set_game_score` and `get_game_high_scores` is an `int`, since
Telegram writes `Integer` there, and that of `send_rich_message` and `send_game` a `str`. The
`media` of an `InputRichMessageMedia` is an `InputRichMessageMediaMedia`, whose `type`
(`"photo"`) is a `str`. A `PassportElementError` is one struct for every kind Telegram has,
told apart by `source`, an enum (`Data`, `Front_Side`, `Selfie` and the rest), and the `type`
of the element it names (`"passport"`, `"address"`) is a `str`. A path in the `media` of an
`InputRichMessageMedia` is uploaded as a part and sent as `attach://file<n>`, while a file id
stays as it is. The release is breaking for the `telegram` skill, since its scripts are now
named for the Bot API method each calls: `send.py` and `reply.py` become `send_message.py`,
with `--reply` to answer the run's message; `react.py` becomes `set_message_reaction.py`,
`send_file.py` `send_document.py`, `edit.py` `edit_message_text.py`, `delete.py`
`delete_message.py` and `fetch_file.py` `get_file.py`. An agent's prompt or `allowed-tools`
naming an old script must name its replacement. The new `call.py METHOD [JSON]` calls any
other Bot API method by its lowerCamel name, takes the parameters as a JSON object and prints
Telegram's result as JSON. The test fake holds the rich messages and drafts a bot sent, the
Passport errors per user, the games a test seeded and the score each user holds on a game
message or an inline message. The page is now
complete, and `bot-api-pending.txt`, which listed the methods a release left for a later one, is
deleted.

**0.16.0** made the seventeen methods for business accounts and stories
actions: `get_business_connection`, `read_business_message`, `delete_business_messages`,
`set_business_account_name`, `set_business_account_username`, `set_business_account_bio`,
`set_business_account_profile_photo`, `remove_business_account_profile_photo`,
`set_business_account_gift_settings`, `get_business_account_star_balance`,
`transfer_business_account_stars`, `get_business_account_gifts`,
`delete_business_account_gift`, `post_story`, `repost_story`, `edit_story` and `delete_story`.
`get_business_connection` gives the `BusinessConnection`, `get_business_account_star_balance`
the `StarAmount`, `get_business_account_gifts` the `OwnedGifts`, and `post_story`,
`repost_story` and `edit_story` the `Story`; the other eleven give nothing. The rules need no
new case. The `chat_id` of `read_business_message` and the `from_chat_id` of `repost_story` are
`int`, since Telegram writes `Integer` there, and the `parse_mode` of `post_story` and
`edit_story` is a `ParseMode`. A path in the `photo` or `video` of the `content` of
`post_story` and `edit_story` (an `InputStoryContent`), and in the `photo` or `animation` of
the `photo` of `set_business_account_profile_photo` (an `InputProfilePhoto`), is uploaded as a
part and sent as `attach://file<n>`, while a file id stays as it is; the `accepted_gift_types`
is an `AcceptedGiftTypes`, `areas` a `list[StoryArea]` and `message_ids` a `list[int]`. The
test fake holds a business account under each connection a test seeds: the connection and the
rights it grants the bot, the name, username and bio, the main and the public profile photo,
the gift settings, the Stars, the gifts, the messages marked read and the stories posted. The
remaining methods were still pending.

**0.15.0** made the seventeen methods for payments, Telegram Stars and gifts
actions: `send_invoice`, `create_invoice_link`, `answer_shipping_query`,
`answer_pre_checkout_query`, `get_my_star_balance`, `get_star_transactions`,
`refund_star_payment`, `edit_user_star_subscription`, `get_available_gifts`, `send_gift`,
`gift_premium_subscription`, `get_user_gifts`, `get_chat_gifts`, `get_unique_gift`,
`convert_gift_to_stars`, `upgrade_gift` and `transfer_gift`. `send_invoice` gives the
`Message`, `create_invoice_link` a `str`, `get_my_star_balance` the `StarAmount`,
`get_star_transactions` the `StarTransactions`, `get_available_gifts` the `Gifts`,
`get_user_gifts` and `get_chat_gifts` the `OwnedGifts` and `get_unique_gift` the `UniqueGift`;
the other nine give nothing. So the rules gained one case, a parameter named for a word afkd
reserves is taken under another name and sent under Telegram's: the `ok` of
`answer_shipping_query` and `answer_pre_checkout_query` is `is_ok`. The `text_parse_mode` of
`send_gift` and `gift_premium_subscription` is a `ParseMode`, and the `photo_url` of
`send_invoice` and `create_invoice_link` is a plain `str`, a URL Telegram fetches and never a
file, so a path there is not uploaded. The test fake holds the invoices a bot sent and the
links it made, the shipping and pre-checkout queries it delivered, each answered once, the
Stars the bot holds with the transactions and the payments behind them, the gifts a user, a
chat or a business account owns, and the unique gifts a name stands for. The remaining
methods were still pending.

**0.14.0** made the twenty methods for stickers, inline mode and web apps
actions: `send_sticker`, `get_sticker_set`, `get_custom_emoji_stickers`, `upload_sticker_file`,
`create_new_sticker_set`, `add_sticker_to_set`, `set_sticker_position_in_set`,
`delete_sticker_from_set`, `replace_sticker_in_set`, `set_sticker_emoji_list`,
`set_sticker_keywords`, `set_sticker_mask_position`, `set_sticker_set_title`,
`set_sticker_set_thumbnail`, `set_custom_emoji_sticker_set_thumbnail`, `delete_sticker_set`,
`answer_inline_query`, `answer_web_app_query`, `save_prepared_inline_message` and
`save_prepared_keyboard_button`. `send_sticker` gives the `Message`, `get_sticker_set` the
`StickerSet`, `get_custom_emoji_stickers` a `list[Sticker]`, `upload_sticker_file` the `File`,
`answer_web_app_query` the `SentWebAppMessage`, `save_prepared_inline_message` the
`PreparedInlineMessage` and `save_prepared_keyboard_button` the `PreparedKeyboardButton`; the
other thirteen give nothing. The rules need no new case. The `sticker` of `upload_sticker_file`
is a plain `InputFile`, so it is always a path, uploaded; the `sticker` of `send_sticker` and
the `thumbnail` of `set_sticker_set_thumbnail` are an `InputFile or String`, so a path is
uploaded and anything else is a file id or a URL; and a path in the `sticker` of an
`InputSticker` (given to `create_new_sticker_set`, `add_sticker_to_set` or
`replace_sticker_in_set`) is uploaded as a part and sent as `attach://file<n>`, while a file
id, such as the one `upload_sticker_file` gave, stays as it is. `sticker_type` of
`create_new_sticker_set` stays a `str`, since its description lists no values to choose from
(`regular`, `mask` or `custom_emoji`), where the `format` of an `InputSticker` and of
`set_sticker_set_thumbnail` is a `Format` and the `sticker_format` of `upload_sticker_file` an
`UploadStickerFileStickerFormat`, each `Static`, `Animated` or `Video`. The test fake holds the
sticker sets the bot made (their owner, title, kind, thumbnail and stickers, each with its
format, emoji, keywords and mask position), the files uploaded for them, the inline queries it
delivered and the web app queries a test seeded, each answered once, and the messages and
buttons prepared for a user. The remaining methods were still pending.

**0.13.0** made the twenty-four methods for the bot's own settings actions:
`get_managed_bot_token`, `replace_managed_bot_token`, `get_managed_bot_access_settings`,
`set_managed_bot_access_settings`, `set_my_settings`, `set_my_commands`, `delete_my_commands`,
`get_my_commands`, `set_my_name`, `get_my_name`, `set_my_description`, `get_my_description`,
`set_my_short_description`, `get_my_short_description`, `set_my_profile_photo`,
`remove_my_profile_photo`, `set_chat_menu_button`, `get_chat_menu_button`,
`set_my_default_administrator_rights`, `get_my_default_administrator_rights`, `verify_user`,
`verify_chat`, `remove_user_verification` and `remove_chat_verification`. The two managed-bot
token calls give a `str`, `get_my_commands` a `list[BotCommand]`, `get_my_name` the `BotName`,
`get_my_description` the `BotDescription`, `get_my_short_description` the
`BotShortDescription`, `get_chat_menu_button` the `MenuButton`,
`get_my_default_administrator_rights` the `ChatAdministratorRights` and
`get_managed_bot_access_settings` the `BotAccessSettings`; the rest give nothing. The rules
need no new case. `set_chat_menu_button` and `get_chat_menu_button` take `chat_id` as an `int`,
since Telegram writes `Integer` there, and a path in the `photo` or `animation` of an
`InputProfilePhoto` is uploaded as `attach://`. The test fake holds the bot's own settings (the
ones `setMySettings` changed, which `get_me` reflects), its commands per scope and language, its
name and descriptions per language, its profile photo, its menu buttons, its default
administrator rights for groups and for channels, the bots it manages with their tokens and
access settings, and the users and chats it verified. The remaining methods were still pending.

**0.12.0** made the thirty methods that set up chats, pin messages, read
chats and run forum topics actions: `set_chat_photo`, `delete_chat_photo`, `set_chat_title`,
`set_chat_description`, `pin_chat_message`, `unpin_chat_message`, `unpin_all_chat_messages`,
`leave_chat`, `get_chat`, `get_chat_administrators`, `get_chat_member_count`,
`get_chat_member`, `get_chat_share_theme_backdrops`, `get_user_personal_chat_messages`,
`set_chat_sticker_set`, `delete_chat_sticker_set`, `get_forum_topic_icon_stickers`,
`create_forum_topic`, `edit_forum_topic`, `close_forum_topic`, `reopen_forum_topic`,
`delete_forum_topic`, `unpin_all_forum_topic_messages`, `edit_general_forum_topic`,
`close_general_forum_topic`, `reopen_general_forum_topic`, `hide_general_forum_topic`,
`unhide_general_forum_topic`, `unpin_all_general_forum_topic_messages` and
`get_user_chat_boosts`. `get_chat` gives the `ChatFullInfo`, `get_chat_member` the
`ChatMember`, `get_chat_administrators` a `list[ChatMember]`, `get_chat_member_count` the count
as an `int`, `get_user_personal_chat_messages` a `list[Message]`,
`get_forum_topic_icon_stickers` a `list[Sticker]`, `create_forum_topic` the `ForumTopic`,
`get_chat_share_theme_backdrops` the `ChatShareThemeBackdrops` and `get_user_chat_boosts` the
`UserChatBoosts`; the rest give nothing. So the rules gained one case, a result Telegram writes
as `Integer` is an `int`. `set_chat_photo`'s `photo` is a plain `InputFile`, so it is always
a path, uploaded. The test fake holds a chat's title, description, photo and sticker set, its
pinned messages, its forum topics and its General topic, the boosts of a user and the
messages of a user's personal chat, and builds a `ChatMember` from the members it already
holds. The remaining methods were still pending.

**0.11.0** made the nineteen methods that manage chat members, permissions,
invite links and join requests actions: `ban_chat_member`, `unban_chat_member`,
`restrict_chat_member`, `promote_chat_member`, `set_chat_administrator_custom_title`,
`set_chat_member_tag`, `ban_chat_sender_chat`, `unban_chat_sender_chat`,
`set_chat_permissions`, `export_chat_invite_link`, `create_chat_invite_link`,
`edit_chat_invite_link`, `create_chat_subscription_invite_link`,
`edit_chat_subscription_invite_link`, `revoke_chat_invite_link`,
`approve_chat_join_request`, `decline_chat_join_request`, `answer_chat_join_request_query` and
`send_chat_join_request_web_app`. They give nothing, but `export_chat_invite_link`, which
gives the new primary link as a `str`, and the five that make, edit or revoke a link, which
give the `ChatInviteLink`; so the rules gained one case, a result Telegram writes as `String`
is a `str`. The test fake holds a user's status in a chat, the sender chats banned from it,
its default permissions, its invite links and its pending join requests with their query
ids. The remaining methods were still pending.

**0.10.0** made the twenty-two methods that edit and delete messages and
answer queries actions: `edit_message_caption`, `edit_message_media`,
`edit_message_live_location`, `stop_message_live_location`, `edit_message_checklist`,
`edit_message_widget_data`, `edit_shared_widget_data`, `edit_message_reply_markup`,
`stop_poll`, `edit_ephemeral_message_text`, `edit_ephemeral_message_media`,
`edit_ephemeral_message_caption`, `edit_ephemeral_message_reply_markup`,
`approve_suggested_post`, `decline_suggested_post`, `delete_messages`,
`delete_ephemeral_message`, `delete_message_reaction`, `delete_all_message_reactions`,
`answer_callback_query`, `answer_widget_query` and `answer_guest_query`. The edits give back
the edited `Message`, or `nil` for a message edited by its `inline_message_id`. A path in the
`media` of `edit_message_media` and of `edit_ephemeral_message_media` is uploaded as
`attach://`, as a media group's is. The test fake keeps the keyboard of a message it holds,
takes one off or changes it as an edit says, lets a test press a button, and holds each query
it issued to being answered once. The remaining methods were still pending.

**0.9.0** made the twenty-two sending and profile methods left in the first
batch actions: `forward_message`, `forward_messages`, `copy_message`, `copy_messages`,
`send_live_photo`, `send_animation`, `send_video_note`, `send_widget`, `send_shared_widget`,
`send_paid_media`, `send_media_group`, `send_location`, `send_venue`, `send_contact`,
`send_poll`, `send_checklist`, `send_dice`, `send_message_draft`, `send_chat_action`,
`get_user_profile_photos`, `get_user_profile_audios` and `set_user_emoji_status`. A path in
the `media` of a media group, of paid media or of a poll is uploaded now, as `attach://`, and
`send_poll` takes its `type` as a `PollType` (`Regular`, `Quiz`). The remaining methods were
still pending.

**0.8.0** widened `service(telegram)` from messages to every kind of update, and
was breaking: every slot takes `bot: telegram.Bot` between the run and the update, so a config
written for 0.7.0 adds it to each slot (`on_run proc(run, bot, update)`) and may call as it
instead of a `telegram.Bot` of its own. One behaviour changes with it: a message with
neither a text nor a file (a sticker, a member joining) in a listed chat starts a run now,
since `allowed_updates` is the filter of what the service takes.

**0.7.0** made the first seventeen methods actions by these rules, [the actions](#the-actions)
below, and dropped what they replaced: the seven hand-written actions (`send`, `send_file`,
`reply`, `react`, `edit`, `delete`, `fetch_file`, which cut a long text, took a
`telegram.Message` and read the bot from a settings file) and the plugin's `[config]` token and
`base_url`. A call is made as the `telegram.Bot` it passes, and the rest of the methods were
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
  Bot API writes them. A field named for one of afkd's reserved words, or not lower_snake,
  fails the generator, naming it. So does a method's parameter, but for `ok` of
  `answer_shipping_query` and `answer_pre_checkout_query`, which an action takes as `is_ok`
  and sends as Telegram's `ok` (`"wire": "ok"` in `src/bot_api.json`).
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
- **`attach`.** A field whose description says `attach://` is marked `"attach": true` in
  `src/bot_api.json`, and the mark is kept when kinds merge: the binary uploads an absolute
  path in such a field, at any depth of a call, as a part and sends `attach://<part>`.
- **Enums.** A `String` whose description quotes two or more words, each of which makes its
  own Ada_Case member, is an enum of them (`Supergroup`, `Text_Link`; `send_poll`'s `type`,
  “quiz” or “regular”, is a `PollType`). A word Telegram sends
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
`list[Update]`, nothing for `True`, `Message?` for a message or `True`); a method with no such
action fails the test, naming it. A second test runs the generator's `--check` against
the kept page. The page is a test input and does not ship: `tools/pack-release` packs the
manifest, the binary, the skill and the licences, and nothing else.

## The actions

Every action is one call any service makes from any slot, as the `telegram.Bot` it passes
first. One hundred and ninety-four are Bot API methods, by
[the rules above](#how-the-bot-api-maps), and one is the plugin's own. After `bot`, a
parameter is Telegram's, by Telegram's name and named-only (`chat_id="-1001234567890"`,
`text="klart"`), the ones Telegram requires required; a chat is its id as a string, or
`@channel` for a public channel.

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
| `forward_message`     | `forwardMessage` | `result[Message, Error]`             |
| `forward_messages`    | `forwardMessages`| `result[list[MessageId], Error]`     |
| `copy_message`        | `copyMessage`    | `result[MessageId, Error]`           |
| `copy_messages`       | `copyMessages`   | `result[list[MessageId], Error]`     |
| `send_live_photo`     | `sendLivePhoto`  | `result[Message, Error]`             |
| `send_animation`      | `sendAnimation`  | `result[Message, Error]`             |
| `send_video_note`     | `sendVideoNote`  | `result[Message, Error]`             |
| `send_widget`         | `sendWidget`     | `result[Message, Error]`             |
| `send_shared_widget`  | `sendSharedWidget` | `result[Message, Error]`           |
| `send_paid_media`     | `sendPaidMedia`  | `result[Message, Error]`             |
| `send_media_group`    | `sendMediaGroup` | `result[list[Message], Error]`       |
| `send_location`       | `sendLocation`   | `result[Message, Error]`             |
| `send_venue`          | `sendVenue`      | `result[Message, Error]`             |
| `send_contact`        | `sendContact`    | `result[Message, Error]`             |
| `send_poll`           | `sendPoll`       | `result[Message, Error]`             |
| `send_checklist`      | `sendChecklist`  | `result[Message, Error]`             |
| `send_dice`           | `sendDice`       | `result[Message, Error]`             |
| `send_message_draft`  | `sendMessageDraft` | `result[nil, Error]`               |
| `send_chat_action`    | `sendChatAction` | `result[nil, Error]`                 |
| `get_user_profile_photos` | `getUserProfilePhotos` | `result[UserProfilePhotos, Error]` |
| `get_user_profile_audios` | `getUserProfileAudios` | `result[UserProfileAudios, Error]` |
| `set_user_emoji_status` | `setUserEmojiStatus` | `result[nil, Error]`             |
| `set_message_reaction`| `setMessageReaction` | `result[nil, Error]`             |
| `answer_callback_query` | `answerCallbackQuery` | `result[nil, Error]`          |
| `answer_widget_query` | `answerWidgetQuery` | `result[nil, Error]`                |
| `answer_guest_query`  | `answerGuestQuery` | `result[SentGuestMessage, Error]`    |
| `edit_message_text`   | `editMessageText`| `result[Message?, Error]`            |
| `edit_message_caption` | `editMessageCaption` | `result[Message?, Error]`         |
| `edit_message_media`  | `editMessageMedia` | `result[Message?, Error]`          |
| `edit_message_live_location` | `editMessageLiveLocation` | `result[Message?, Error]` |
| `stop_message_live_location` | `stopMessageLiveLocation` | `result[Message?, Error]` |
| `edit_message_checklist` | `editMessageChecklist` | `result[Message, Error]`      |
| `edit_message_widget_data` | `editMessageWidgetData` | `result[nil, Error]`       |
| `edit_shared_widget_data` | `editSharedWidgetData` | `result[nil, Error]`         |
| `edit_message_reply_markup` | `editMessageReplyMarkup` | `result[Message?, Error]` |
| `stop_poll`           | `stopPoll`       | `result[Poll, Error]`                |
| `edit_ephemeral_message_text` | `editEphemeralMessageText` | `result[nil, Error]` |
| `edit_ephemeral_message_media` | `editEphemeralMessageMedia` | `result[nil, Error]` |
| `edit_ephemeral_message_caption` | `editEphemeralMessageCaption` | `result[nil, Error]` |
| `edit_ephemeral_message_reply_markup` | `editEphemeralMessageReplyMarkup` | `result[nil, Error]` |
| `approve_suggested_post` | `approveSuggestedPost` | `result[nil, Error]`          |
| `decline_suggested_post` | `declineSuggestedPost` | `result[nil, Error]`          |
| `delete_message`      | `deleteMessage`  | `result[nil, Error]`                 |
| `delete_messages`     | `deleteMessages` | `result[nil, Error]`                 |
| `delete_ephemeral_message` | `deleteEphemeralMessage` | `result[nil, Error]`      |
| `delete_message_reaction` | `deleteMessageReaction` | `result[nil, Error]`        |
| `delete_all_message_reactions` | `deleteAllMessageReactions` | `result[nil, Error]` |
| `ban_chat_member`     | `banChatMember`  | `result[nil, Error]`                 |
| `unban_chat_member`   | `unbanChatMember` | `result[nil, Error]`                |
| `restrict_chat_member` | `restrictChatMember` | `result[nil, Error]`            |
| `promote_chat_member` | `promoteChatMember` | `result[nil, Error]`              |
| `set_chat_administrator_custom_title` | `setChatAdministratorCustomTitle` | `result[nil, Error]` |
| `set_chat_member_tag` | `setChatMemberTag` | `result[nil, Error]`               |
| `ban_chat_sender_chat` | `banChatSenderChat` | `result[nil, Error]`             |
| `unban_chat_sender_chat` | `unbanChatSenderChat` | `result[nil, Error]`         |
| `set_chat_permissions` | `setChatPermissions` | `result[nil, Error]`            |
| `export_chat_invite_link` | `exportChatInviteLink` | `result[str, Error]`       |
| `create_chat_invite_link` | `createChatInviteLink` | `result[ChatInviteLink, Error]` |
| `edit_chat_invite_link` | `editChatInviteLink` | `result[ChatInviteLink, Error]` |
| `create_chat_subscription_invite_link` | `createChatSubscriptionInviteLink` | `result[ChatInviteLink, Error]` |
| `edit_chat_subscription_invite_link` | `editChatSubscriptionInviteLink` | `result[ChatInviteLink, Error]` |
| `revoke_chat_invite_link` | `revokeChatInviteLink` | `result[ChatInviteLink, Error]` |
| `approve_chat_join_request` | `approveChatJoinRequest` | `result[nil, Error]`     |
| `decline_chat_join_request` | `declineChatJoinRequest` | `result[nil, Error]`     |
| `answer_chat_join_request_query` | `answerChatJoinRequestQuery` | `result[nil, Error]` |
| `send_chat_join_request_web_app` | `sendChatJoinRequestWebApp` | `result[nil, Error]` |
| `set_chat_photo`      | `setChatPhoto`   | `result[nil, Error]`                 |
| `delete_chat_photo`   | `deleteChatPhoto` | `result[nil, Error]`                |
| `set_chat_title`      | `setChatTitle`   | `result[nil, Error]`                 |
| `set_chat_description` | `setChatDescription` | `result[nil, Error]`            |
| `pin_chat_message`    | `pinChatMessage` | `result[nil, Error]`                 |
| `unpin_chat_message`  | `unpinChatMessage` | `result[nil, Error]`               |
| `unpin_all_chat_messages` | `unpinAllChatMessages` | `result[nil, Error]`         |
| `leave_chat`          | `leaveChat`      | `result[nil, Error]`                 |
| `get_chat`            | `getChat`        | `result[ChatFullInfo, Error]`        |
| `get_chat_administrators` | `getChatAdministrators` | `result[list[ChatMember], Error]` |
| `get_chat_member_count` | `getChatMemberCount` | `result[int, Error]`            |
| `get_chat_member`     | `getChatMember`  | `result[ChatMember, Error]`          |
| `get_chat_share_theme_backdrops` | `getChatShareThemeBackdrops` | `result[ChatShareThemeBackdrops, Error]` |
| `get_user_personal_chat_messages` | `getUserPersonalChatMessages` | `result[list[Message], Error]` |
| `set_chat_sticker_set` | `setChatStickerSet` | `result[nil, Error]`              |
| `delete_chat_sticker_set` | `deleteChatStickerSet` | `result[nil, Error]`         |
| `get_forum_topic_icon_stickers` | `getForumTopicIconStickers` | `result[list[Sticker], Error]` |
| `create_forum_topic`  | `createForumTopic` | `result[ForumTopic, Error]`        |
| `edit_forum_topic`    | `editForumTopic` | `result[nil, Error]`                 |
| `close_forum_topic`   | `closeForumTopic` | `result[nil, Error]`                |
| `reopen_forum_topic`  | `reopenForumTopic` | `result[nil, Error]`               |
| `delete_forum_topic`  | `deleteForumTopic` | `result[nil, Error]`               |
| `unpin_all_forum_topic_messages` | `unpinAllForumTopicMessages` | `result[nil, Error]` |
| `edit_general_forum_topic` | `editGeneralForumTopic` | `result[nil, Error]`       |
| `close_general_forum_topic` | `closeGeneralForumTopic` | `result[nil, Error]`     |
| `reopen_general_forum_topic` | `reopenGeneralForumTopic` | `result[nil, Error]`   |
| `hide_general_forum_topic` | `hideGeneralForumTopic` | `result[nil, Error]`       |
| `unhide_general_forum_topic` | `unhideGeneralForumTopic` | `result[nil, Error]`   |
| `unpin_all_general_forum_topic_messages` | `unpinAllGeneralForumTopicMessages` | `result[nil, Error]` |
| `get_user_chat_boosts` | `getUserChatBoosts` | `result[UserChatBoosts, Error]`   |
| `get_managed_bot_token` | `getManagedBotToken` | `result[str, Error]`            |
| `replace_managed_bot_token` | `replaceManagedBotToken` | `result[str, Error]`    |
| `get_managed_bot_access_settings` | `getManagedBotAccessSettings` | `result[BotAccessSettings, Error]` |
| `set_managed_bot_access_settings` | `setManagedBotAccessSettings` | `result[nil, Error]` |
| `set_my_settings`     | `setMySettings`  | `result[nil, Error]`                 |
| `set_my_commands`     | `setMyCommands`  | `result[nil, Error]`                 |
| `delete_my_commands`  | `deleteMyCommands` | `result[nil, Error]`               |
| `get_my_commands`     | `getMyCommands`  | `result[list[BotCommand], Error]`    |
| `set_my_name`         | `setMyName`      | `result[nil, Error]`                 |
| `get_my_name`         | `getMyName`      | `result[BotName, Error]`             |
| `set_my_description`  | `setMyDescription` | `result[nil, Error]`               |
| `get_my_description`  | `getMyDescription` | `result[BotDescription, Error]`    |
| `set_my_short_description` | `setMyShortDescription` | `result[nil, Error]`        |
| `get_my_short_description` | `getMyShortDescription` | `result[BotShortDescription, Error]` |
| `set_my_profile_photo` | `setMyProfilePhoto` | `result[nil, Error]`             |
| `remove_my_profile_photo` | `removeMyProfilePhoto` | `result[nil, Error]`         |
| `set_chat_menu_button` | `setChatMenuButton` | `result[nil, Error]`             |
| `get_chat_menu_button` | `getChatMenuButton` | `result[MenuButton, Error]`      |
| `set_my_default_administrator_rights` | `setMyDefaultAdministratorRights` | `result[nil, Error]` |
| `get_my_default_administrator_rights` | `getMyDefaultAdministratorRights` | `result[ChatAdministratorRights, Error]` |
| `verify_user`         | `verifyUser`     | `result[nil, Error]`                 |
| `verify_chat`         | `verifyChat`     | `result[nil, Error]`                 |
| `remove_user_verification` | `removeUserVerification` | `result[nil, Error]`        |
| `remove_chat_verification` | `removeChatVerification` | `result[nil, Error]`        |
| `send_sticker`        | `sendSticker`    | `result[Message, Error]`             |
| `get_sticker_set`     | `getStickerSet`  | `result[StickerSet, Error]`          |
| `get_custom_emoji_stickers` | `getCustomEmojiStickers` | `result[list[Sticker], Error]` |
| `upload_sticker_file` | `uploadStickerFile` | `result[File, Error]`             |
| `create_new_sticker_set` | `createNewStickerSet` | `result[nil, Error]`          |
| `add_sticker_to_set`  | `addStickerToSet` | `result[nil, Error]`                |
| `set_sticker_position_in_set` | `setStickerPositionInSet` | `result[nil, Error]` |
| `delete_sticker_from_set` | `deleteStickerFromSet` | `result[nil, Error]`        |
| `replace_sticker_in_set` | `replaceStickerInSet` | `result[nil, Error]`          |
| `set_sticker_emoji_list` | `setStickerEmojiList` | `result[nil, Error]`          |
| `set_sticker_keywords` | `setStickerKeywords` | `result[nil, Error]`            |
| `set_sticker_mask_position` | `setStickerMaskPosition` | `result[nil, Error]`    |
| `set_sticker_set_title` | `setStickerSetTitle` | `result[nil, Error]`           |
| `set_sticker_set_thumbnail` | `setStickerSetThumbnail` | `result[nil, Error]`    |
| `set_custom_emoji_sticker_set_thumbnail` | `setCustomEmojiStickerSetThumbnail` | `result[nil, Error]` |
| `delete_sticker_set`  | `deleteStickerSet` | `result[nil, Error]`               |
| `answer_inline_query` | `answerInlineQuery` | `result[nil, Error]`              |
| `answer_web_app_query` | `answerWebAppQuery` | `result[SentWebAppMessage, Error]` |
| `save_prepared_inline_message` | `savePreparedInlineMessage` | `result[PreparedInlineMessage, Error]` |
| `save_prepared_keyboard_button` | `savePreparedKeyboardButton` | `result[PreparedKeyboardButton, Error]` |
| `send_invoice`        | `sendInvoice`    | `result[Message, Error]`             |
| `create_invoice_link` | `createInvoiceLink` | `result[str, Error]`              |
| `answer_shipping_query` | `answerShippingQuery` | `result[nil, Error]`          |
| `answer_pre_checkout_query` | `answerPreCheckoutQuery` | `result[nil, Error]` |
| `get_my_star_balance` | `getMyStarBalance` | `result[StarAmount, Error]`        |
| `get_star_transactions` | `getStarTransactions` | `result[StarTransactions, Error]` |
| `refund_star_payment` | `refundStarPayment` | `result[nil, Error]`              |
| `edit_user_star_subscription` | `editUserStarSubscription` | `result[nil, Error]` |
| `get_available_gifts` | `getAvailableGifts` | `result[Gifts, Error]`            |
| `send_gift`           | `sendGift`       | `result[nil, Error]`                 |
| `gift_premium_subscription` | `giftPremiumSubscription` | `result[nil, Error]`  |
| `get_user_gifts`      | `getUserGifts`   | `result[OwnedGifts, Error]`          |
| `get_chat_gifts`      | `getChatGifts`   | `result[OwnedGifts, Error]`          |
| `get_unique_gift`     | `getUniqueGift`  | `result[UniqueGift, Error]`          |
| `convert_gift_to_stars` | `convertGiftToStars` | `result[nil, Error]`           |
| `upgrade_gift`        | `upgradeGift`    | `result[nil, Error]`                 |
| `transfer_gift`       | `transferGift`   | `result[nil, Error]`                 |
| `get_business_connection` | `getBusinessConnection` | `result[BusinessConnection, Error]` |
| `read_business_message` | `readBusinessMessage` | `result[nil, Error]`          |
| `delete_business_messages` | `deleteBusinessMessages` | `result[nil, Error]`    |
| `set_business_account_name` | `setBusinessAccountName` | `result[nil, Error]`   |
| `set_business_account_username` | `setBusinessAccountUsername` | `result[nil, Error]` |
| `set_business_account_bio` | `setBusinessAccountBio` | `result[nil, Error]`     |
| `set_business_account_profile_photo` | `setBusinessAccountProfilePhoto` | `result[nil, Error]` |
| `remove_business_account_profile_photo` | `removeBusinessAccountProfilePhoto` | `result[nil, Error]` |
| `set_business_account_gift_settings` | `setBusinessAccountGiftSettings` | `result[nil, Error]` |
| `get_business_account_star_balance` | `getBusinessAccountStarBalance` | `result[StarAmount, Error]` |
| `transfer_business_account_stars` | `transferBusinessAccountStars` | `result[nil, Error]` |
| `get_business_account_gifts` | `getBusinessAccountGifts` | `result[OwnedGifts, Error]` |
| `delete_business_account_gift` | `deleteBusinessAccountGift` | `result[nil, Error]` |
| `post_story`          | `postStory`      | `result[Story, Error]`               |
| `repost_story`        | `repostStory`    | `result[Story, Error]`               |
| `edit_story`          | `editStory`      | `result[Story, Error]`               |
| `delete_story`        | `deleteStory`    | `result[nil, Error]`                 |
| `send_rich_message`   | `sendRichMessage` | `result[Message, Error]`            |
| `send_rich_message_draft` | `sendRichMessageDraft` | `result[nil, Error]`        |
| `set_passport_data_errors` | `setPassportDataErrors` | `result[nil, Error]`       |
| `send_game`           | `sendGame`       | `result[Message, Error]`             |
| `set_game_score`      | `setGameScore`   | `result[Message?, Error]`            |
| `get_game_high_scores` | `getGameHighScores` | `result[list[GameHighScore], Error]` |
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
  The same goes for `live_photo`, `animation` and `video_note`.
- **A file inside a struct is a path, a file id or a URL too.** The `media` of a media group,
  of paid media, of a poll, of an option of a poll, and the `thumbnail`, `cover` and `photo`
  beside it, are fields Telegram fills with `attach://`: an absolute path there is uploaded
  as a part named `file0`, `file1` and on, in the order the call holds them, and the field
  sent is `attach://file0`; anything else is sent as it is. A path that is not there is
  refused naming where it sits in the call (`send_media_group: parameter media: [0].media: …`).
- **`send_media_group`** takes two to ten items and gives back the `list[Message]` of the
  album, one message each, which share a `media_group_id`. A video or a document of it can
  be an id while its photo is a path.
- **`send_poll`** takes its `type` as `Regular` or `Quiz`, its `options` as
  `telegram.InputPollOption` structs (the text, and a `media` that is a path, an id or a
  URL), and the `media` and `explanation_media` of the poll the same way.
- **`send_chat_action`**'s `action` is a `str`, one of Telegram's words (`typing`,
  `upload_photo`, `record_video`, …), since Telegram lists them in a table and not in the
  parameter's description. Telegram's refusal of any other is the error.
- **`send_message_draft`, `send_chat_action` and `set_user_emoji_status`** give nothing;
  `forward_messages`, `copy_message` and `copy_messages` give back `MessageId`s.
- **`get_updates`** gives each update as an `Update` handle, the shape a `service(telegram)`
  claims. A bot's updates have one reader, so it is for a bot no service reads: Telegram
  answers a second reader, or one while a webhook is set, with a 409.
- **`set_message_reaction`** sets the bot's reaction to the message, `reaction=[]` or none
  takes it off. Only Telegram's own reaction emoji work — 👍 👌 👀 🔥 🎉 ❤ among them, ✅ not
  — and Telegram's refusal of any other, `REACTION_INVALID`, is the error.
- **An edit** (`edit_message_text`, `edit_message_caption`, `edit_message_media`,
  `edit_message_live_location`, `stop_message_live_location`, `edit_message_reply_markup`)
  gives back the edited message, or `nil` when Telegram answers `True` for a message edited by
  its `inline_message_id`. It names its message by `chat_id` with `message_id`, or by
  `inline_message_id`. `edit_message_checklist` gives back the `Message` and `stop_poll` the
  closed `Poll`. An edit that changes nothing is Telegram's refusal, `message is not
  modified`, as the error; leaving `reply_markup` out takes the keyboard off.
- **`edit_message_media` and `edit_ephemeral_message_media`** take the new `media` as a
  `telegram.InputMedia`: a path in its `media`, `thumbnail` or `cover` is uploaded as a part
  and sent as `attach://file0`, and anything else is sent as it is, a file id or a URL.
- **The ephemeral methods** (`edit_ephemeral_message_text`, `…_media`, `…_caption`,
  `…_reply_markup` and `delete_ephemeral_message`) name the message by `chat_id`, the
  `receiver_user_id` who got it and its `ephemeral_message_id`, and give nothing.
- **`answer_callback_query`, `answer_widget_query` and `answer_guest_query`** answer a query
  by the `id` the update carries (`callback_query.id`, `widget_query.id`, the
  `guest_query_id` of a guest message); a query is answered once, and a second answer, or one
  too late, is Telegram's refusal as the error. `answer_guest_query` gives back the
  `SentGuestMessage`, whose `inline_message_id` names the message it sent.
- **`delete_messages`** takes the `message_ids` as a `list[int]` and gives nothing;
  `delete_message_reaction` and `delete_all_message_reactions` take the `user_id` or the
  `actor_chat_id` whose reaction goes.
- **Members and permissions.** `ban_chat_member` (with `until_date` and `revoke_messages`),
  `unban_chat_member` (`only_if_banned` leaves a user who is not banned in the chat),
  `restrict_chat_member`, `promote_chat_member` (a right left out is left as it is, and every
  right `False` demotes), `set_chat_administrator_custom_title`, `set_chat_member_tag`,
  `ban_chat_sender_chat` and `unban_chat_sender_chat` give nothing. A restriction and a chat's
  default permissions, in `set_chat_permissions`, are a `telegram.ChatPermissions` with the
  rights written (`telegram.ChatPermissions{ can_send_messages: false }`), and
  `use_independent_chat_permissions` says they are set one by one.
- **Invite links.** `export_chat_invite_link` gives the chat's new primary link as a `str`,
  and the old one stops working. `create_chat_invite_link`, `edit_chat_invite_link`,
  `create_chat_subscription_invite_link`, `edit_chat_subscription_invite_link` and
  `revoke_chat_invite_link` give the `ChatInviteLink`, whose `invite_link` is the link; the
  edits and the revoke name the link by it. Telegram refuses a `member_limit` on a link that
  has `creates_join_request`, and a subscription period other than 2592000 seconds (30 days),
  as the error.
- **Join requests.** A `service(telegram)` that lists `Chat_Join_Request` in `allowed_updates`
  gets each request as `update.chat_join_request`. `approve_chat_join_request` and
  `decline_chat_join_request` take the `chat_id` and the `user_id` of its `from`, and give
  nothing; a request that is not pending is Telegram's refusal, `HIDE_REQUESTER_MISSING`.
  A request that carries a `query_id` is a query to answer once, by that id:
  `answer_chat_join_request_query` takes `result=Approve`, `Decline` or `Queue` (leave the
  decision to the chat's other administrators), and `send_chat_join_request_web_app` opens a
  Mini App at `web_app_url` first, without answering it.
- **A chat's settings.** `set_chat_photo` takes its `photo` as an absolute path, always
  uploaded (a file id or a URL is no photo to set), `delete_chat_photo` takes it off, and
  `set_chat_title`, `set_chat_description`, `set_chat_sticker_set` and
  `delete_chat_sticker_set` set the title, the description and the group's sticker set. All
  give nothing. Telegram refuses a photo or a title in a private chat as the error.
- **Pins.** `pin_chat_message` pins the `message_id`, `disable_notification` pins it without
  a sound, and `unpin_chat_message` unpins it, or the latest pin when `message_id` is left
  out. `unpin_all_chat_messages` clears every pin of the chat. A message sent into a forum
  topic is pinned in that topic, and `unpin_all_forum_topic_messages` clears the topic's. A message that does not exist is Telegram's refusal,
  `message to pin not found`.
- **Reading a chat.** `get_chat` gives the `ChatFullInfo`, `get_chat_member` the `ChatMember`
  of a user, `get_chat_administrators` the `list[ChatMember]` of the chat's administrators,
  and `get_chat_member_count` the count as an `int`. `get_user_chat_boosts` gives the
  `UserChatBoosts` a user gave a chat, `get_user_personal_chat_messages` the last messages of
  a user's personal chat, `get_chat_share_theme_backdrops` the `ChatShareThemeBackdrops`, and
  `leave_chat` leaves the chat, which Telegram does not find after.
- **Forum topics.** `create_forum_topic` gives the `ForumTopic`, whose `message_thread_id` is
  the `message_thread_id` the other methods and `send_message` take. Its `icon_color` is one
  of Telegram's six, `7322096`, `16766590`, `13338331`, `9367192`, `16749490` or `16478047`,
  and another is an error. `edit_forum_topic`, `close_forum_topic`, `reopen_forum_topic`,
  `delete_forum_topic` and `unpin_all_forum_topic_messages` take the topic by it and give
  nothing; a topic that does not exist is `TOPIC_ID_INVALID`, an edit of a closed one
  `TOPIC_CLOSED`, and a call that changes nothing (closing a closed topic, reopening an open
  one) `TOPIC_NOT_MODIFIED`.
  `get_forum_topic_icon_stickers` lists the stickers an `icon_custom_emoji_id` may be.
- **The General topic** has no id to take: `edit_general_forum_topic`,
  `close_general_forum_topic`, `reopen_general_forum_topic`, `hide_general_forum_topic`,
  `unhide_general_forum_topic` and `unpin_all_general_forum_topic_messages` act on it, and
  give nothing.
- **The bot's commands and their scopes.** `set_my_commands` takes the `commands` as a
  `list[BotCommand]` (at most a hundred), a `scope` as a `telegram.BotCommandScope` and a
  `language_code`: `telegram.BotCommandScope{ type: Chat_Member, chat_id: chat, user_id: 42 }`
  sets them for one member of one chat, and none is the default scope for every language.
  `get_my_commands` gives the `list[BotCommand]` of exactly that scope and language, empty if
  none is set, and `delete_my_commands` removes them. Telegram shows a user the most specific
  list that is set.
- **Name and descriptions, per language.** `set_my_name`, `set_my_description` and
  `set_my_short_description` set the bot's name (up to 64 characters), description (512) and
  short description (120) for a `language_code`, or for every language with none, and an
  empty text removes the dedicated one. `get_my_name`, `get_my_description` and
  `get_my_short_description` give the `BotName`, `BotDescription` and `BotShortDescription`
  of a language, the one for every language when it has none of its own.
- **The profile photo.** `set_my_profile_photo` takes an `InputProfilePhoto`: `type: Static`
  with a `photo`, or `type: Animated` with an `animation` and its `main_frame_timestamp` as a
  `float`. A path in the `photo` or the `animation` is read and uploaded as `attach://file0`,
  anything else is sent as it is, a file id or a URL. `remove_my_profile_photo` takes it off.
- **The menu button.** `set_chat_menu_button` takes a `menu_button` as a `telegram.MenuButton`
  (`type: Commands`, `Default`, or `Web_App` with its `text` and a `web_app:
  telegram.WebAppInfo{ url: … }`) for the private chat `chat_id`, an `int`, or the bot's
  default button with no `chat_id`. `get_chat_menu_button` gives the `MenuButton` of a chat,
  the default one for a chat with none of its own. A chat that is no private chat of the bot
  is Telegram's `chat not found`.
- **Default administrator rights.** `set_my_default_administrator_rights` takes `rights` as a
  `telegram.ChatAdministratorRights`: the rights Telegram suggests when a user adds the bot as
  an administrator, for groups and supergroups, or for channels with `for_channels=true`, the
  two kept apart; none clears them. `get_my_default_administrator_rights` gives them back for
  either.
- **`set_my_settings`** changes the bot's own settings, each one given and the rest left as
  they are: whether it supports inline queries, its inline placeholder, whether it needs the
  location, the share of chosen inline results it receives (`inline_feedback_share_denominator`:
  0, 1, 10, 100 or 1000, another is refused), whether it can join groups, read all their
  messages, connect to business, manage bots, take guest and join request queries, use topics
  (`has_topics_enabled`, `allows_users_to_create_topics`, `has_topic_sidebar`) and talk to
  other bots, and the `callback_query_mode` (`Default`, `Auto` or `Inline`, sent as
  `default`, `auto` or `inline`). `get_me` gives them back.
- **Managed bots.** `get_managed_bot_token` and `replace_managed_bot_token` take the
  `user_id` of a bot this bot manages and give its token as a `str`; the replaced one stops
  working. `set_managed_bot_access_settings` restricts it to its owner and the users of
  `added_user_ids`, a `list[int]` of at most ten, and `get_managed_bot_access_settings` gives
  the `BotAccessSettings`, whose `added_users` are those users. A user that is no managed bot of
  this bot is Telegram's refusal.
- **Verification.** `verify_user` and `verify_chat` verify a user or a chat on behalf of the
  organization the bot represents, with a `custom_description` of up to seventy characters,
  its `custom_description_parse_mode` as a `ParseMode` or its `custom_description_entities` as
  a `list[MessageEntity]` (Telegram supports only `Text_Link` entities there), and `remove_user_verification` and
  `remove_chat_verification` take it away. All give nothing.
- **`send_sticker` and `upload_sticker_file`.** `send_sticker` sends a sticker as a path (an
  absolute one is uploaded as the part `sticker`), a file id or a URL, with the `emoji` it is
  to carry if it was just uploaded, and gives the `Message`; a sticker of a set the bot made is
  sent as the set holds it. `upload_sticker_file` takes the `sticker` as an absolute path only,
  always uploaded, with its `sticker_format` (`Static`, `Animated` or `Video`) and the `user_id`
  of the owner, and gives the `File`, whose `file_id` an `InputSticker` takes.
- **Sticker sets.** `create_new_sticker_set` takes the `name` (it ends in `_by_` and the bot's
  username, and is not taken), the `title`, a `sticker_type` of `regular`, `mask` or
  `custom_emoji` (a `str`) and `needs_repainting`, and the `stickers` as `telegram.InputSticker`
  structs: a `sticker` that is an absolute path is uploaded as `attach://file0`, `file1` and on,
  a file id stays one, with its `format` (`Static`, `Animated` or `Video`), its `emoji_list`, its
  `keywords` and, for a mask, its `mask_position` as a `telegram.MaskPosition{ point: Eyes,
  x_shift: 0.5, y_shift: 0.25, scale: 1.0 }`. `add_sticker_to_set` and `replace_sticker_in_set`
  take one `InputSticker` the same way. `get_sticker_set` gives the `StickerSet`, and
  `get_custom_emoji_stickers` a `list[Sticker]` of the custom emoji ids it is given.
  `set_sticker_position_in_set`, `delete_sticker_from_set`, `set_sticker_emoji_list`,
  `set_sticker_keywords` and `set_sticker_mask_position` name a sticker by its file id (no
  `keywords` or `mask_position` takes them off), `set_sticker_set_title` retitles a set,
  `set_sticker_set_thumbnail` sets its thumbnail from a path, a file id or a URL in a `Format`
  (none drops it), `set_custom_emoji_sticker_set_thumbnail` names a sticker by its
  `custom_emoji_id`, and `delete_sticker_set` deletes it. All of these give nothing. A set that
  does not exist is Telegram's refusal, `STICKERSET_INVALID`, and a sticker that is in no set
  of the bot's `STICKER_INVALID`.
- **Inline mode and web apps.** A `service(telegram)` that lists `Inline_Query` in
  `allowed_updates` gets each query as `update.inline_query`, and `answer_inline_query` answers
  it by its `id` with `results`, a `list[telegram.InlineQueryResult]` of at most 50 (each
  carries its `type`, such as `Article` or `Photo`, its `id` and the fields of its kind), a
  `cache_time`, `is_personal`, a `next_offset` and a `button`, a `telegram.InlineQueryResultsButton`
  that opens a `web_app` or starts the bot with a `start_parameter`. A query is answered once;
  a second answer, one too late, or more than 50 results is Telegram's refusal as the error.
  `answer_web_app_query` answers a Mini App's `web_app_query_id` with one `result` and gives
  the `SentWebAppMessage`, whose `inline_message_id` names the message it sent.
  `save_prepared_inline_message` stores a `result` for a user's Mini App, with `allow_user_chats`,
  `allow_bot_chats`, `allow_group_chats` and `allow_channel_chats`, and gives the
  `PreparedInlineMessage` (its `id` and `expiration_date`); `save_prepared_keyboard_button`
  stores a `telegram.KeyboardButton` that has `request_users`, `request_chat` or
  `request_managed_bot` (any other is `BUTTON_TYPE_INVALID`) and gives the
  `PreparedKeyboardButton` with its `id`.
- **Invoices and their queries.** `send_invoice` sends an invoice into a chat with its `title`,
  `description`, `payload`, `currency` and `prices`, a `list[telegram.LabeledPrice]`, and gives
  the `Message`; `create_invoice_link` takes the same and gives the link as a `str`. Their
  optional parameters are Telegram's (`provider_token`, `max_tip_amount`,
  `suggested_tip_amounts`, `provider_data`, `photo_url`, the `need_*` and `send_*_to_provider`
  flags, `is_flexible`, a `reply_markup` whose first button is a `pay` button). The `photo_url`
  is a URL, a `str` Telegram fetches, and never a file. An invoice in `XTR` (Telegram Stars)
  takes a `provider_token` that is empty or left out and exactly one price, and the
  `subscription_period` of a link, 2592000 seconds (30 days), makes it a subscription, for
  Stars only. A service that lists `Shipping_Query` or `Pre_Checkout_Query` in
  `allowed_updates` gets each as `update.shipping_query` or `update.pre_checkout_query`, and
  answers it once, by its `id`:
  `answer_shipping_query` with `is_ok=true` and its `shipping_options`, a
  `list[telegram.ShippingOption]`, or `is_ok=false` and an `error_message`, and
  `answer_pre_checkout_query` with `is_ok=true`, or `is_ok=false` and an `error_message`
  (`is_ok` is Telegram's `ok`, which afkd reserves as a name, and is sent as `ok`). Both give
  nothing; a second answer, or one too late, is Telegram's refusal as the error.
- **Telegram Stars.** `get_my_star_balance` gives the `StarAmount` the bot holds, and
  `get_star_transactions` the `StarTransactions`, from an `offset` and up to a `limit` of 100.
  `refund_star_payment` refunds the payment of a `user_id` by its `telegram_payment_charge_id`
  and gives nothing; a charge Telegram does not know is `CHARGE_ID_INVALID`, and one refunded
  already `CHARGE_ALREADY_REFUNDED`. `edit_user_star_subscription` cancels, with
  `is_canceled=true`, or re-enables a subscription of a user by its charge id, and gives
  nothing.
- **Gifts.** `get_available_gifts` gives the `Gifts` a bot may send. `send_gift` sends one by
  its `gift_id` to a `user_id` or a `chat_id` (one of the two), paid in Stars from the bot's
  balance, with a `text` of up to 128 characters in a `text_parse_mode` (a `ParseMode`) or
  `text_entities`, and `pay_for_upgrade`; `gift_premium_subscription` gives a user Telegram
  Premium for a `month_count` of 3, 6 or 12 at the `star_count` of that pair (1000, 1500 or
  2500), with a `text` the same way. Both give nothing. `get_user_gifts` and
  `get_chat_gifts` give the `OwnedGifts` of a user or a chat, filtered by `exclude_unlimited`,
  `exclude_limited_upgradable`, `exclude_limited_non_upgradable`, `exclude_from_blockchain`
  and `exclude_unique` (and, for a chat, `exclude_unsaved` and `exclude_saved`), sorted by
  `sort_by_price` and read a page at a time by `offset`, a `str` the last page gave as its
  `next_offset`, and a `limit` of up to 100; `get_unique_gift` gives the `UniqueGift` a `name`
  stands for. A gift of a business account, named by its `business_connection_id` and
  `owned_gift_id`, is turned into Stars by `convert_gift_to_stars` (a regular gift only),
  upgraded to a unique one by `upgrade_gift` (with `keep_original_details` and the
  `star_count` the upgrade costs) and moved to the chat `new_owner_chat_id` by `transfer_gift`
  (a unique gift only, with its `star_count`); all three give nothing.
- **Business accounts.** A business account the bot manages is named by its
  `business_connection_id`, which a `business_connection` update, or the
  `business_connection_id` of a `business_message`, carries. `get_business_connection` gives
  the `BusinessConnection` with the `rights` the account granted the bot, and every other call
  needs the one right it names (`can_read_messages`, `can_edit_name`, `can_view_gifts_and_stars`
  and the rest), and a call without it is Telegram's refusal as the error.
  `read_business_message` marks the message `message_id` of the private chat `chat_id`, an `int`,
  as read. `delete_business_messages` deletes the `message_ids`, a `list[int]` of one to a
  hundred messages of one chat. `set_business_account_name` takes a `first_name` and a
  `last_name`, `set_business_account_username` a `username` and `set_business_account_bio` a
  `bio`; a `last_name`, `username` or `bio` that is left out or empty is cleared.
  `set_business_account_profile_photo` takes an `InputProfilePhoto` as the bot's own is taken,
  a path uploaded and anything else sent as it is, and `is_public=true` makes it the public
  photo, which stays visible when the account hides its main one;
  `remove_business_account_profile_photo` takes the main photo off, or the public one with
  `is_public=true`. `set_business_account_gift_settings` takes `show_gift_button` and the
  `accepted_gift_types`, a `telegram.AcceptedGiftTypes` with its five flags. All of these give
  nothing. `get_business_account_star_balance` gives the account's Stars as a `StarAmount`,
  `transfer_business_account_stars` moves a `star_count` of 1 to 10000 of them to the bot's own
  balance (more than the account has is `BALANCE_TOO_LOW`) and gives nothing,
  `get_business_account_gifts` gives the `OwnedGifts` of the account, filtered, sorted and
  paged as `get_chat_gifts`' are, and `delete_business_account_gift` deletes a regular gift
  that isn't limited and wasn't refunded by its `owned_gift_id` for no Stars and gives
  nothing.
- **Stories.** `post_story` posts a story on an account, with its `content`, a
  `telegram.InputStoryContent` (`type: Photo` with a `photo`, or `type: Video` with a `video`,
  its `duration`, `cover_frame_timestamp` and `is_animation`; a path in either is uploaded as
  `attach://file0` and anything else is a file id or a URL), an `active_period` of 21600,
  43200, 86400 or 172800 seconds, a `caption` in a `parse_mode` (a `ParseMode`) or with
  `caption_entities`, `areas`, a `list[telegram.StoryArea]` each of a
  `telegram.AreaPosition` (percentages of the story, and a `rotation_angle`) and a
  `telegram.StoryAreaType` (`type: Link` with its `url`, or `Location`, `Suggested_Reaction`,
  `Weather`, `Unique_Gift` with theirs), and `post_to_chat_page` and `protect_content`. It gives
  the `Story`, whose `id` the other three name it by. `edit_story` takes a new `content`,
  `caption` and `areas` for a story the bot posted, and a caption or areas it is not given
  are cleared; `delete_story` deletes one, and `repost_story` posts one the bot posted on the
  account of the chat `from_chat_id`, an `int`, as `from_story_id` on this one, for its own
  `active_period`; both accounts must have granted `can_manage_stories`. `edit_story` and
  `repost_story` give the `Story`, and `delete_story` nothing. A story the account does not hold
  is `STORY_ID_INVALID`, and a period Telegram does not take is the error.
- **Rich messages.** `send_rich_message` sends a `rich_message`, a
  `telegram.InputRichMessage` with exactly one of `html`, `markdown` and `blocks`; none, or
  more than one, is Telegram's refusal as the error. `media` lists the files that `html` or
  `markdown` refers to by `id`, each an `InputRichMessageMedia` whose `media` is a
  `telegram.InputRichMessageMediaMedia` (a `type` such as `"photo"`, and a `media` that is a
  path, uploaded as `attach://file0`, or a file id or a URL, sent as it is). `is_rtl` and
  `skip_entity_detection` are `bool`s. `blocks` is a `list[telegram.InputRichBlock]` of the
  blocks that hold no text (a divider, a photo by file id): Telegram writes the text of a
  block as `RichText`, a string, an array or an object, and the plugin reads that as the
  object's fields only, so a string or an array has no text kept, in `blocks` or in the
  `rich_message` of a message read back; write the text in `html` or `markdown`. Like
  `send_message` it takes `business_connection_id`, `message_thread_id`,
  `ephemeral_message_parameters`, `reply_parameters`, `reply_markup` and the rest, and gives
  the `Message`. `send_rich_message_draft` streams a draft of one to a private chat: its
  `chat_id` and `draft_id` are `int`s, a `draft_id` of 0 is Telegram's refusal, and a draft
  sent again under the same `draft_id` updates the one before. It gives nothing.
- **Passport.** `set_passport_data_errors` tells a `user_id` which of the Passport elements
  they gave contain errors, so they can fix them: `errors` is a
  `list[telegram.PassportElementError]` of one struct for every kind Telegram has, told apart
  by `source` (`Data`, `Front_Side`, `Reverse_Side`, `Selfie`, `File`, `Files`,
  `Translation_File`, `Translation_Files`, `Unspecified`) with the `type` of the element as a
  `str` (`"passport"`, `"address"`), the `message` the user reads and the fields of its kind
  (`field_name`, `data_hash`, `file_hash`, `file_hashes`, `element_hash`). It gives nothing; an
  error that lacks a field of its `source` is Telegram's refusal.
- **Games.** `send_game` sends the game by its `game_short_name`, the one BotFather holds, to
  a `chat_id` that is a `str`; its `reply_markup` is a `telegram.InlineKeyboardMarkup` whose
  first button is the game's (left out, Telegram puts a "Play" button there), and it gives
  the `Message`, with the `game`. A game that is not set up for the bot is
  `GAME_SHORT_NAME_INVALID`. A player pressing the button is a `callback_query` with
  `game_short_name` set. `set_game_score` sets a `score` for a `user_id` on the game's
  message, named by `chat_id` (an `int`) and `message_id` or by `inline_message_id`; Telegram
  does not lower a score unless `force=true` (`BOT_SCORE_NOT_MODIFIED`), and edits the game's
  message to show the table unless `disable_edit_message=true`. It gives the edited `Message`,
  or `nil` for a message named by `inline_message_id`. `get_game_high_scores` gives the
  `list[GameHighScore]` for a `user_id` on a message named the same way: the player and their
  neighbours in the table, each with its `position`, `user` and `score`.
- **`download_file(bot, file_path, to)`** writes the bytes a `File`'s `file_path` names, from
  `get_file`, to the absolute path `to`, whose directory must exist. Telegram hands a bot
  files of up to 20 MB, and refuses a larger one.

A service that takes join requests answers the query of one that carries a `query_id`, and
makes a link for the user who asked (a request without a `query_id` is approved with
`telegram.approve_chat_join_request(bot, chat_id=chat, user_id=request.from.id)`):

```conf
import "std:int"
import "@afkd/telegram"

gate :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "-1001234567890"
  allowed_updates Chat_Join_Request
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    request := update.chat_join_request
    if request != nil {
      chat := "#{int.to_str(request.chat.id)}"
      query := request.query_id
      if query != nil {
        match telegram.answer_chat_join_request_query(bot, chat_join_request_query_id=query, result=Approve) {
          Ok() => { }
          Err(e) => fail("telegram.answer_chat_join_request_query: #{e.message}")
        }
      }
      match telegram.create_chat_invite_link(bot, chat_id=chat, name="for #{request.from.first_name}", member_limit=1) {
        Ok(link) => {
          $ echo #{link.invite_link}
        }
        Err(e) => fail("telegram.create_chat_invite_link: #{e.message}")
      }
    }
  }
}
```

A service that opens a forum topic for each job posts into it, pins the post there, and
reports how many members the chat has:

```conf
import "std:int"
import "@afkd/telegram"

jobs :: service(telegram) {
  token "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats "-1001234567890"
  work_dir "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    message := update.message
    if message != nil {
      chat := "#{int.to_str(message.chat.id)}"
      match telegram.create_forum_topic(bot, chat_id=chat, name="Job #{int.to_str(message.message_id)}") {
        Ok(topic) => {
          match telegram.send_message(bot, chat_id=chat, message_thread_id=topic.message_thread_id, text="Started") {
            Ok(sent) => {
              match telegram.pin_chat_message(bot, chat_id=chat, message_id=sent.message_id, disable_notification=true) {
                Ok() => { }
                Err(e) => fail("telegram.pin_chat_message: #{e.message}")
              }
            }
            Err(e) => fail("telegram.send_message: #{e.message}")
          }
        }
        Err(e) => fail("telegram.create_forum_topic: #{e.message}")
      }
      match telegram.get_chat_member_count(bot, chat_id=chat) {
        Ok(count) => {
          $ echo #{int.to_str(count)} members
        }
        Err(e) => fail("telegram.get_chat_member_count: #{e.message}")
      }
    }
  }
}
```

A service that sets the bot's commands for the members of a chat in Swedish, and shows a Mini
App as the menu button of the private chat it is talking in:

```conf
import "@afkd/telegram"

setup :: service(telegram) {
  token "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats "-1001234567890", "111111111"
  work_dir "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    message := update.message
    if message != nil {
      match telegram.set_my_commands(
        bot,
        commands=[
          telegram.BotCommand{ command: "status", description: "Visa läget" },
          telegram.BotCommand{ command: "deploy", description: "Starta en utrullning" },
        ],
        scope=telegram.BotCommandScope{ type: Chat_Administrators, chat_id: "-1001234567890" },
        language_code="sv",
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_my_commands: #{e.message}")
      }
      match telegram.set_chat_menu_button(
        bot,
        chat_id=message.chat.id,
        menu_button=telegram.MenuButton{ type: Web_App, text: "Dashboard", web_app: telegram.WebAppInfo{ url: "https://example.com/dashboard" } },
      ) {
        Ok() => { }
        Err(e) => fail("telegram.set_chat_menu_button: #{e.message}")
      }
      match telegram.get_my_commands(bot, scope=telegram.BotCommandScope{ type: Chat_Administrators, chat_id: "-1001234567890" }, language_code="sv") {
        Ok(commands) => {
          for command in commands {
            $ echo #{command.command} #{command.description}
          }
        }
        Err(e) => fail("telegram.get_my_commands: #{e.message}")
      }
    }
  }
}
```

A service that answers an inline query with one article, and builds a sticker set from a
picture on its disk for the user who asked:

```conf
import "@afkd/telegram"

inline :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "111111111"
  allowed_updates Inline_Query
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    query := update.inline_query
    if query != nil {
      match telegram.answer_inline_query(
        bot,
        inline_query_id=query.id,
        results=[
          telegram.InlineQueryResult{
            type: Article,
            id: "status",
            title: "Deploy status",
            input_message_content: telegram.InputMessageContent{ message_text: "All green" },
          },
        ],
        cache_time=30,
        is_personal=true,
      ) {
        Ok() => { }
        Err(e) => fail("telegram.answer_inline_query: #{e.message}")
      }
      match telegram.create_new_sticker_set(
        bot,
        user_id=query.from.id,
        name="widgets_by_acme_bot",
        title="Widgets",
        stickers=[
          telegram.InputSticker{ sticker: "/srv/acme/widgets/rocket.webp", format: Static, emoji_list: [ "🚀" ] },
        ],
      ) {
        Ok() => { }
        Err(e) => fail("telegram.create_new_sticker_set: #{e.message}")
      }
    }
  }
}
```

A service that answers each pre-checkout query of a purchase, and invoices the user who asked
for it in Telegram Stars:

```conf
import "std:int"
import "@afkd/telegram"

shop :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "111111111"
  allowed_updates Message, Pre_Checkout_Query
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    query := update.pre_checkout_query
    if query != nil {
      match telegram.answer_pre_checkout_query(bot, pre_checkout_query_id=query.id, is_ok=true) {
        Ok() => { }
        Err(e) => fail("telegram.answer_pre_checkout_query: #{e.message}")
      }
    }
    message := update.message
    if message != nil {
      match telegram.send_invoice(
        bot,
        chat_id="#{int.to_str(message.chat.id)}",
        title="Poster",
        description="A poster of a drift",
        payload="poster-1",
        currency="XTR",
        prices=[ telegram.LabeledPrice{ label: "Poster", amount: 50 } ],
      ) {
        Ok(invoice) => {
          $ echo #{int.to_str(invoice.message_id)}
        }
        Err(e) => fail("telegram.send_invoice: #{e.message}")
      }
    }
  }
}
```

A service that takes the connections and messages of a business account reads the account's
Stars, and posts a story from a picture on its disk on the account:

```conf
import "std:int"
import "@afkd/telegram"

desk :: service(telegram) {
  token           "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0"
  chats           "111111111"
  allowed_updates Business_Connection, Business_Message
  work_dir        "/srv/acme/widgets"

  on_run proc(run, bot, update) {
    message := update.business_message
    if message != nil {
      connection := message.business_connection_id
      if connection != nil {
        match telegram.get_business_account_star_balance(bot, business_connection_id=connection) {
          Ok(balance) => {
            $ echo #{int.to_str(balance.amount)} Stars
          }
          Err(e) => fail("telegram.get_business_account_star_balance: #{e.message}")
        }
        match telegram.post_story(
          bot,
          business_connection_id=connection,
          content=telegram.InputStoryContent{ type: Photo, photo: "/srv/acme/widgets/story.jpg" },
          active_period=86400,
          caption="Open today",
        ) {
          Ok(story) => {
            $ echo #{int.to_str(story.id)}
          }
          Err(e) => fail("telegram.post_story: #{e.message}")
        }
      }
    }
  }
}
```

**Nothing is queued.** Every action is done at once or refused, and a Telegram out of reach
is an error. A call Telegram refuses is an error that says `Telegram refused it (error_code
400): Bad Request: chat not found`, its code and its description. A 429 is waited out while
its wait fits the call's 45 seconds, and is an error naming the wait otherwise.

**The bot.** A call is made as the `telegram.Bot` it passes, with a token that is not empty,
by a `service(telegram)` or any other service, and a service reading one bot can call as
another. A `service(telegram)`'s slots are passed its own as `bot`. The plugin keeps no settings of its own, and no settings file.

## Name the skill

The `telegram` skill gives an agent the calls it needs, one script each, named for the Bot API
method it calls: `send_message.py` (with `--reply` to answer the run's message),
`set_message_reaction.py`, `edit_message_text.py`, `delete_message.py`, `send_document.py` and
`get_file.py`; and `call.py METHOD [JSON]`, which calls any other method of the Bot API by its
name, with its parameters as a JSON object, and prints the result as JSON
(`call.py sendGame '{"chat_id": "-1001234567890", "game_short_name": "lumberjack"}'`). Name it
in the agent's `skills`, as `@afkd/telegram/telegram`. The scripts read the env a
`service(telegram)` run carries, so an agent replies to and reacts on the message it was
handed with no argument but its text; a run of any other service sets the four variables in
its `env`. An update of a kind that names no message, such as a `poll_answer`, carries no
`TELEGRAM_MESSAGE_ID`, and a `poll` no `TELEGRAM_CHAT_ID` either. The scripts are the skill's own, and keep their own rules: they split a long
text, which the actions do not, print the id of every message they send for a later
`edit_message_text.py` or `delete_message.py`, and wait out a 429 for the time Telegram asks, five tries in all.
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
Its `getUpdates` answers only the kinds of update the request's `allowed_updates` lists, and
Telegram's default of kinds when it is `[]`, and the wire suite holds one update of each of nine
kinds to the unit, thread, env and brief this README says for it.

The fake keeps a message's inline keyboard as Telegram does: a send or a copy carries it, an
edit sets or replaces it, and an edit that leaves it out takes it off. A test presses a
button of a held message (`press`), which delivers the `callback_query` with a minted id,
and the fake holds the answer each query is given, once. The wire suite presses a two-row
keyboard and checks the answered query and the message left with no keyboard, and the drift
gate does the same through a real daemon.

The fake holds the members of a chat too: a user's status (`member`, `administrator`,
`restricted`, `left` or `kicked`) with the until date, permissions, rights, custom title and
tag the bot set, the messages a ban with `revoke_messages` deletes, the sender chats banned
from a chat and its default permissions, its invite links with the primary one (an export
revokes the one before it), and the join requests pending, each delivered as a
`chat_join_request` update, with the `query_id` of one that carries it. It answers as
Telegram does where Telegram refuses: a user or a chat it does not know, a request that is
not pending (`HIDE_REQUESTER_MISSING`), an invite link the chat does not hold, a
`member_limit` with `creates_join_request`, a subscription period other than 30 days, and a
join request query it did not issue or that is answered already. The wire suite calls each of
the nineteen actions with its required parameters and every optional, holds the body the fake
got and the value given back (nothing, the `str` link, the `ChatInviteLink`) and the state the
fake holds afterwards, and checks one refusal.

The fake holds a chat's own settings, pins, topics and boosts too: its title, description,
photo and sticker set; the messages pinned, kept per forum
topic, the topic a message is sent into and the one it is pinned in; the topics created
(each with its color, icon and closed state, and a service message that is the topic's
first), the General topic's name, closed and hidden state, and the boosts and personal-chat
messages a test seeds. It answers as Telegram does where Telegram refuses: a message to pin
that is not held, a topic it does not know, an edit of a closed topic, a call that changes
nothing, an icon color of none of the six, a photo or a title in a private chat, and a chat
that was left. The wire suite calls each of the thirty actions with its required parameters
and every optional, holds the body the fake got and the value given back (nothing, the
`int` count, the `ChatFullInfo`, the `ChatMember`s, the `ForumTopic`, the `UserChatBoosts`)
and the state the fake holds afterwards, and checks one refusal of each kind.

The fake holds the bot's own settings too: what `setMySettings` changed, which `getMe`'s
`BotFullInfo` reflects; its commands per scope and language code; its name, description and
short description per language, the one for every language read when a language has none; its
profile photo, from the `attach://` part or the file id it names; its menu button per private
chat and by default; its default administrator rights, kept apart for groups and channels; the
bots it manages, which a test seeds with a token and access settings and whose token a replace
mints anew; and the users and chats it verified with their custom descriptions. It answers as
Telegram does where Telegram refuses: a user that is no managed bot of the bot, a name over
64 characters, a description over 512 or a short description over 120, more than a hundred
commands, an `inline_feedback_share_denominator` other than 0, 1, 10, 100 or 1000, more than
ten `added_user_ids`, a menu button for a chat that is no private chat it knows, and a path on
a disk inside an `InputProfilePhoto`. The wire suite calls each of the twenty-four actions
with its required parameters and every optional, holds the body the fake got and the value
given back (nothing, the `str` token, the `list[BotCommand]`, the `BotName` and its two kin,
the `MenuButton`, the `ChatAdministratorRights`, the `BotAccessSettings`) and the state the
fake holds afterwards, and checks one refusal of each kind.

The fake holds sticker sets, inline queries and prepared messages too: the sets a bot made,
each with its title, type, stickers in their order (their emoji, keywords, mask position and
format), thumbnail and a `custom_emoji_id` for each sticker of a custom emoji set; the files
`uploadStickerFile` took; the inline queries a test seeds, each answered once with the results,
cache time and button it was given; the Mini App queries it answers; and the prepared messages
and keyboard buttons it stored, each with an id. It answers as Telegram does where Telegram
refuses: a set that does not exist (`STICKERSET_INVALID`), a sticker that is in no set
(`STICKER_INVALID`), a set name taken or not ending in `_by_` and the bot's username, more than
50 results, a button of a kind that cannot be prepared (`BUTTON_TYPE_INVALID`), and a query
answered already or too old. The last sticker deleted from a set removes the set. The wire
suite calls each of the twenty actions with its required parameters and every optional, holds
the body the fake got (an `InputSticker`'s path as the part `file0`) and the value given back
(nothing, the `Message`, the `StickerSet`, the `File`, the `SentWebAppMessage`, the
`PreparedInlineMessage`, the `PreparedKeyboardButton`) and the state the fake holds
afterwards, and checks one refusal of each kind.

The fake holds payments, Telegram Stars and gifts too: the invoices a bot sent and the links
it made; the shipping and pre-checkout queries a test delivers, each answered once; the Stars
the bot holds, with the transactions that moved them and the payments behind them (the charge
each refund names, and whether a subscription is canceled); the gifts a user or a chat owns,
which share one list for a user and its private chat; the gifts of a business account, which
a test seeds and which belong to the account described next; and the unique gifts a name
stands for. It answers as Telegram does where Telegram refuses: an invoice in Stars with more
than one price or a `provider_token` that is not empty, a `subscription_period` without Stars or
other than 30 days, a shipping query answered `ok` with no options or not `ok` with no message,
a charge it does not hold (`CHARGE_ID_INVALID`) or has refunded (`CHARGE_ALREADY_REFUNDED`), a
gift of none of the catalogue, a gift to a user and a chat at once, a Premium subscription of
none of the three pairs, a Star balance too low to pay a gift or a subscription, a gift converted
that is not regular or transferred that is not unique, a gift of a business account it does not
hold, and a query answered already or too old. The wire suite calls each of the seventeen actions
with its required parameters and every optional, holds the body the fake got and the value given
back (nothing, the `Message`, the `str` link, the `StarAmount`, the `StarTransactions`, the
`Gifts`, the `OwnedGifts`, the `UniqueGift`) and the state the fake holds afterwards, and
checks one refusal of each kind.

The fake holds business accounts and stories too, each account under the connection a test
seeds (the user it is of, the business bot rights granted to the bot and its Stars): the
`BusinessConnection` `get_business_connection` gives, the name, username and bio, the main and
the public profile photo (from the `attach://` part or the file id it names), the gift
settings, the Stars (which a conversion of a gift grows and a transfer to the bot lowers, and
which a paid upgrade or transfer of a gift still takes none of), the gifts, the messages
marked read, and the stories posted, each a `Story` of the account's private chat held with
its content, caption, areas and period. It answers as Telegram does where Telegram refuses: a
connection it does not hold (`BUSINESS_CONNECTION_INVALID`), a call whose business bot right
the connection lacks (`can_manage_stories` on both accounts for a repost, and for deleting a
message the right to delete the bot's own or any), a message the connection does not hold, a
balance too low (`BALANCE_TOO_LOW`), a gift the account does not own, deleting a gift that is
unique, limited or refunded, a story it does not hold (`STORY_ID_INVALID`) and an
`active_period` of none of the four. The wire suite calls each of the seventeen actions with
its required parameters and every optional (a photo by path and a video by file id, an
`AcceptedGiftTypes`, an `InputStoryContent`, an `AreaPosition` in a `StoryArea`, the
`message_ids`, `caption_entities` and `areas` lists), holds the body the fake got (the story's
photo and the profile photo as the part `file0`, byte for byte), the value given back (nothing,
the `BusinessConnection`, the `StarAmount`, the `OwnedGifts`, the `Story`) and the state the
fake holds afterwards, and checks one refusal of each kind.

The fake holds rich messages, Passport errors and games too: the rich messages and drafts a
bot sent (each held as it was given, with its media parts resolved, and a draft kept per chat
and `draft_id`), the Passport errors per user, the games a test seeds by short name, and the score each user holds on a game
message or an inline one, which `set_game_score` raises (or lowers with `force`) and
`get_game_high_scores` reads back as the player's neighbours and the top of the table. It
answers as Telegram does where Telegram refuses: a `rich_message` with none or more than one
of `html`, `markdown` and `blocks`, a `draft_id` of 0, a Passport error that lacks a field of
its `source`, a game it was not given (`GAME_SHORT_NAME_INVALID`), a game keyboard whose first
button does not launch it, and a score that does not beat the one held (`BOT_SCORE_NOT_MODIFIED`).
The wire suite calls each of the six actions with its required parameters and every optional
(the `html` and its media by path, `blocks` by file id, every kind of Passport error, a score
by message and by inline message), holds the body the fake got and the value given back
(nothing, the `Message`, `nil`, the `list[GameHighScore]`) and the state the fake holds
afterwards, and checks one refusal of each kind. The completeness test holds the manifest to
all 194 methods, so a method with no action is a failure of its own.

The fake holds a file to Telegram's `attach://` rule as well, for every method: a value
`attach://file0` needs a part of that name in the form, a part nothing refers to is invalid,
and a path on disk in a media field is invalid, since Telegram would take it for a file id.
The wire suite holds a media group's photo to its bytes as the part `file0` and its video to
its file id as sent, and a poll's three files, its media, its explanation's and an option's,
to three parts.

The drift gate under `drift/@afkd/telegram` installs the packed release through
the `afk` first on `PATH` and runs the daemon `afkd` against the same fake.
