---
name: telegram
description: Talk in the Telegram chat this run works for, as its bot — reply to the message that started the run, react to it, send a text or a file to the chat, edit or delete a message the bot sent, fetch a file a message carries, and call any other method of the Bot API by its name. Reply or send to report a meaningful event — a finished task, a blocker you could not resolve, a decision that changed the approach — and react to acknowledge the message; send a file to hand over a report, a log or an artifact that is the evidence for such an event. Not for routine chatter.
allowed-tools: Bash(*/send_message.py *), Bash(*/set_message_reaction.py *), Bash(*/send_document.py *), Bash(*/edit_message_text.py *), Bash(*/delete_message.py *), Bash(*/get_file.py *), Bash(*/call.py *)
requires-executables: [python3]
---

## The update this run works

A run of a `service(telegram)` starts on one update the bot received, of any kind the service
asks for: a message, an edited message, a channel post, a button pressed (`callback_query`), a
reaction, a poll answer, an inline query and the rest. Its brief, `task/README.md`, holds it.
For a message kind (`message`, `edited_message`, `channel_post` and the like) the brief holds
who sent it, in which chat, when, what it replies to, its text, and a line per file it carries
with its file id. For any other kind it names the kind and the update id, the chat and the
sender where it has them, and one `field: value` line per field of the update. The files of a
message are already in `task/`, and the brief links each by its relative path,
`![photo.jpg](<photo.jpg>)` or `[report.pdf](<report.pdf>)`: read them there. A file the brief
lists by its id alone was not downloaded (over 20 MB, or one Telegram refused), and
`get_file.py` takes that id. That brief is the only way to read an incoming update: Telegram
hands a bot's updates to one reader, the service, so this skill reads none. The service also
sets the env every script reads, so you pass no credential:

- `TELEGRAM_BOT_TOKEN` — the bot's token.
- `TELEGRAM_API_URL` — the Bot API's root.
- `TELEGRAM_CHAT_ID` — the chat the update is placed by, else its sender (a `callback_query`
  by its message's chat, a `poll_answer` by its `voter_chat`, else its user);
  `send_message.py`, `set_message_reaction.py`, `send_document.py`, `edit_message_text.py` and
  `delete_message.py` act in that chat unless you pass `--chat-id ID`, and `call.py` takes the
  chat only as `chat_id` in its JSON parameters. Unset for a `poll`, which has neither.
- `TELEGRAM_MESSAGE_ID` — the id of the message the update is about, which
  `send_message.py --reply` and `set_message_reaction.py` act on unless you pass
  `--message ID`. Set only for a message kind, a
  `callback_query` that has a message, and a `message_reaction`; unset for every other kind.

A run of any other service has them only when its config sets them in `env`. A script that
needs one that is unset exits 1 naming it.

## Reply to the message

Run the bundled helper yourself through the Bash tool, **substituting your real reply** for
the placeholder. Never run it with the placeholder text — the helper rejects it and exits 2.

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/send_message.py" --reply "<REPLACE WITH YOUR REPLY>"`

The reply is sent verbatim, as plain text, to the message the run works (`$TELEGRAM_MESSAGE_ID`,
or `--message ID` to reply to another). It prints a `sent message <id>` line for every message
it sent; keep the id to edit or delete it later.

## React to the message

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/set_message_reaction.py" 👀`

It sets the bot's reaction to the message: 👀 when you take it on, 👍 when it is done. Only
Telegram's own reaction emoji work — 👍 👌 👀 🔥 🎉 ❤ 🙏 🤝 among them, ✅ not — and Telegram
refuses any other with `REACTION_INVALID`, which the helper passes on. `""` takes the
reaction off.

## Send a text to the chat

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/send_message.py" "<REPLACE WITH YOUR MESSAGE>"`

It sends the text verbatim to the chat, as a message of its own rather than a reply (`--reply`
makes it one), and prints a `sent message <id>` line for every message it sent.

## Send a file to the chat

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/send_document.py" "<REPLACE WITH THE FILE'S PATH>" --caption "what it is"`

It sends the file's bytes as they are, under its own name, and prints the id of the message
it sent. Optional flags:

- `--kind KIND` — how Telegram shows it: `document` (the default, any file), `photo`,
  `video`, `audio` or `voice`.
- `--caption TEXT` — the text under it, at most 1024. A longer caption is refused, not
  cut: put the rest in a message of its own.

A file over 50 MB, or a photo over 10 MB, is refused before anything is sent.

## Edit or delete a message the bot sent

Pass the id a helper printed. To replace its text, **substituting your real text** for the
placeholder:

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/edit_message_text.py" 4712 "<REPLACE WITH THE NEW TEXT>"`

A message that carries a file has its caption replaced instead. An edit is never split: a
text over 4096, or over 1024 for a caption, is refused. To delete one:

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/delete_message.py" 4712`

## Fetch a file a message carries

Pass the file id the brief lists, and the path to write it to, whose directory must exist:

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/get_file.py" BQACAgQAAxkBAAIBPWcS "$AFKD_SCRATCH_DIR/deploy.log"`

It prints the path it wrote. Telegram hands a bot files of up to 20 MB and refuses a larger
one.

## Call any other method of the Bot API

Every script above is one Bot API method named in its file: `send_message.py` calls
`sendMessage`, `get_file.py` `getFile`. For any other method (a rich message, a game and its
scores, a poll, a chat's settings, a Passport error and the rest) pass its name as Telegram
writes it, lowerCamel, and its parameters as one JSON object, exactly as
https://core.telegram.org/bots/api documents them:

!`"${CLAUDE_PLUGIN_ROOT}/skills/telegram/call.py" getMe`

```
"${CLAUDE_PLUGIN_ROOT}/skills/telegram/call.py" sendGame '{"chat_id": '"$TELEGRAM_CHAT_ID"', "game_short_name": "lumberjack"}'
```

The parameters are `{}` when you pass none. It prints the result as JSON (the object or list
Telegram answers, or `true`), sends no chat of its own (name `chat_id` in the parameters, `$TELEGRAM_CHAT_ID` for the run's own chat) and
no file part (a file parameter takes a file id or a URL). A method name that is not lowerCamel
and parameters that are not a JSON object are refused, exit 2, before any request; Telegram's
refusal is passed on, exit 1.

## Long texts and rate limits

A text over Telegram's 4096 is sent as several messages, each cut after its last newline
inside the cap, or at the cap when there is none; only the first part of a reply replies,
and every part's id is printed. Telegram counts its caps in UTF-16 units, so an emoji counts
two. When Telegram answers 429, a helper waits the time it asks and tries again, five tries
in all.

## When to message

Send only for meaningful events: a finished task, a blocker you could not resolve, an
approach that changed. Do not send routine progress chatter.

## Failure handling

If a helper exits non-zero it has failed — **surface that failure** (report it as a
blocker), do not retry it blindly.
