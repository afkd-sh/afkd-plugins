# `@afkd/trello`

A **provider** plugin with one trigger kind, [`service(trello)`](#servicetrello-intake): it
fires when a card lands in a watched list of a Trello board, and passes the service's slots
the claimed card and a `trello.Account`, through which they move the card across the board as
work starts, finishes, or fails, and attach a file to it or fetch one back. The same account
[reads Trello](#reading-trello-through-a-trelloaccount): a board's cards, one card, a card's
comments, checklists and attachments, and a board's lists, labels and members, from any
service's slots or run, and
[writes it](#writing-trello-through-a-trelloaccount): cards, labels, members, comments,
checklists, check items and attachments made, changed and deleted. A call is a read, a write,
or refused: there is no other kind. The plugin also ships the `trello` skill an agent works
the card through, one script per Trello operation: read the card, its comments, checklists
and attachments, and the board around it; write them; and ask a question that parks the card
until a human replies.

It is afkd's built-in Trello trigger, moved out of afkd: the same keys, renamed to match
the other plugins', the same claim,
watermark, attempt and park comments on the card, the same claim-journal keys and session
threads, the same run environment and the same brief. A claim or a park the built-in left
on a live card is recognised, renewed and released by the plugin, and the other way round,
so switching from one to the other strands nothing; so does a card a 0.17 release claimed or
parked. The few places the plugin behaves differently are listed
[at the end](#where-it-differs-from-the-built-in), and what 0.18 changed for a config
[just before](#what-breaks). See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afk install @afkd/trello
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-trello` binary, its `skills/` and the `LICENSE-MIT` and
`LICENSE-APACHE` texts, nothing else. Nothing is compiled on your host, and no Rust
toolchain is needed there. Installing it needs **afkd 0.2.755 or newer**, the first that
holds a plugin's enum words to Ada_Case, which this manifest writes (`Top`, `Bottom`); with
it, `afk update @afkd/trello` also moves a copy an older afkd built from source onto the
finished release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/trello/Cargo.toml
$ tools/pack-release trello /tmp/afkd-release @afkd/trello/target/release/afkd-trello
$ afk install /tmp/afkd-release/afkd-trello
```

Run it on **afkd 0.2.241 or newer**, the first that hands a slot the fields this plugin
sends with a claim: this is a manifest v2 plugin, which a
[config in the afk language](https://afkd.sh/docs/reference/) imports; afkd passes its slots the
claimed card as a `trello.Card` and the service's `trello.Account`, and sends each call a slot
makes as a `call`. An older afkd refuses the manifest when it is installed.

The configs below are written in the afk language of **afkd 0.2.875 or newer**, which lets a
slot head leave its parameters' types to its kind, `on_done proc(run, account, card,
outcome)`; an older afkd still runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `trello`:

```conf
import "std:duration"
import "std:env"
import "@afkd/trello"

TRELLO_BOARD   :: "https://trello.com/b/REPLACE_ME/board"
TRELLO_API_KEY :: env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset")
TRELLO_TOKEN   :: env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset")

task :: proc() {
  $ cat $AFKD_SCRATCH_DIR/task/README.md
}

develop :: service(trello) {
  board        TRELLO_BOARD
  api_key      TRELLO_API_KEY
  token        TRELLO_TOKEN
  claim_from   "Up for Grabs"
  min_age      1m
  max_attempts 2
  every        1m~3m

  on_claim proc(account, card) {
    match trello.add_member(account, card) {
      Ok(_) => { }
      Err(e) => fail("trello.add_member: #{e.message}")
    }
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }
  on_done proc(run, account, card, outcome) {
    match trello.update_card(account, card, list="Review", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
    match trello.create_comment(account, card, "afkd landed this card in #{duration.to_str(outcome.duration)}.") {
      Ok(_) => { }
      Err(e) => fail("trello.create_comment: #{e.message}")
    }
  }
  on_park proc(run, account, card, outcome) {
    match trello.create_comment(account, card, "parked after #{duration.to_str(outcome.duration)}: waiting for a reply.") {
      Ok(_) => { }
      Err(e) => fail("trello.create_comment: #{e.message}")
    }
  }
  on_fail proc(run, account, card, outcome) {
    match trello.update_card(account, card, list="Backlog", at=Bottom) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
    match trello.add_label(account, card, "Problem") {
      Ok(_) => { }
      Err(e) => fail("trello.add_label: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) { task() }
}
```

The credentials come from the daemon's environment, so they never sit in the file. Every
slot is passed the `account` the service's `api_key`, `token` and `base_url` build, and
reaches Trello [through it](#reading-trello-through-a-trelloaccount), as a config does
anywhere else; each call names the card it acts on — the `card` its slot is passed, or any
other — so it reads the same wherever it is written. Each returns a result: a call Trello
refuses is an `.err` the slot sees, and a slot that does not match it has not noticed. A
failing `on_claim` gives the card back and fails the run; a failing post-run slot is logged
and changes nothing.

## Name the skill

The skill is the plugin's own, so it is named with the plugin's name in front:

```conf
import "ai:claude"

// The agent a `service(trello)` runs: the skill is what lets it work the card.
builder :: agent(claude) {
  model  "sonnet"
  skills "@afkd/trello/trello"
}
```

Nothing hands it to an agent on its own; a `skills` list has to name it. Each of its scripts
is one Trello operation under the operation's name: it takes the operation's parameters, the
required ones as arguments and the others as flags of their own names
(`update_card.py --list "Review" --at bottom`), does what the operation does, and prints what
the operation gives back, as JSON — a handle as `{"id", "key", "fields"}`, shaped as the
plugin's own, a list as an array, and nothing as `null`. A script reaches Trello through the
`TRELLO_API_KEY`, `TRELLO_TOKEN`, `TRELLO_BOARD_ID` and `TRELLO_CARD_ID` every
`service(trello)` run carries: the card defaults to the run's, `--card` names another, and the
board defaults to the run's, `--board` names another. A list, a label and a member are named
by their exact name, and one the board lacks is refused naming what it has. A script refuses
as the operation does, with the operation's own sentence, and exits non-zero; `add_label.py`
never creates a label, and `remove_label.py` and `remove_member.py` on something the card
lacks print the card and write nothing. Each is a `python3` program of the standard library
alone. `card.py` and `cards.py` print the description itself, a card's handle as the script
shapes it, since they read Trello directly and write no file.

| Script                   | Does                                           |
|--------------------------|------------------------------------------------|
| `card.py`                | `trello.card`                                  |
| `cards.py`               | `trello.cards`                                 |
| `comments.py`            | `trello.comments`                              |
| `checklists.py`          | `trello.checklists`                            |
| `check_items.py`         | `trello.check_items`                           |
| `attachments.py`         | `trello.attachments`                           |
| `download_attachment.py` | `trello.download_attachment`                   |
| `me.py`                  | `trello.me`                                    |
| `boards.py`              | `trello.boards`                                |
| `lists.py`               | `trello.lists`                                 |
| `labels.py`              | `trello.labels`                                |
| `members.py`             | `trello.members`                               |
| `create_card.py`         | `trello.create_card`                           |
| `update_card.py`         | `trello.update_card`                           |
| `archive_card.py`        | `trello.archive_card`                          |
| `unarchive_card.py`      | `trello.unarchive_card`                        |
| `delete_card.py`         | `trello.delete_card`                           |
| `create_comment.py`      | `trello.create_comment`                        |
| `update_comment.py`      | `trello.update_comment`                        |
| `delete_comment.py`      | `trello.delete_comment`                        |
| `create_checklist.py`    | `trello.create_checklist`                      |
| `delete_checklist.py`    | `trello.delete_checklist`                      |
| `create_check_item.py`   | `trello.create_check_item`                     |
| `update_check_item.py`   | `trello.update_check_item`                     |
| `delete_check_item.py`   | `trello.delete_check_item`                     |
| `create_attachment.py`   | `trello.create_attachment`                     |
| `delete_attachment.py`   | `trello.delete_attachment`                     |
| `add_label.py`           | `trello.add_label`                             |
| `remove_label.py`        | `trello.remove_label`                          |
| `add_member.py`          | `trello.add_member`, the member defaulting to `me` |
| `remove_member.py`       | `trello.remove_member`, the member defaulting to `me` |
| `ask.py`                 | posts a question and parks the run             |

The skill's `SKILL.md` says when to use each and what each can reach.

## `service(trello)` (intake)

Fires when a card lands in a watched list; its slots move cards across the board as work
starts, finishes, or fails, by [calls through the account](#writing-trello-through-a-trelloaccount)
they are passed. Its secrets stay with the plugin and the run. The kind is named `intake` in
the plugin's manifest and is its main one, so a config writes it `service(trello)`.

| Key            | Type        | Notes                                  |
|----------------|-------------|----------------------------------------|
| `api_key`      | `str`       | Trello API key; required               |
| `token`        | `str`       | Trello token; required                 |
| `base_url`     | `str`       | API base; defaults to the public Trello API, `https://api.trello.com/1` (a test seam) |
| `board`        | `str`       | board address; required                |
| `claim_from`   | `list[str]` | the lists new cards are claimed from, in the order written, each from the top; one name or several; required |
| `only_labels`  | `list[str]` | claim only a card carrying **every** one of these labels; default unset (no label filter) |
| `only_members` | `list[str]` | `"me"` or usernames, `[ "me", "alice" ]`: claim only a card **one of** these members is already on; default unset (the head card is claimed) |
| `skip_labels`  | `list[str]` | never claim a card carrying any of these labels; skip wins over `only_labels`; default unset |
| `min_age`      | `duration`  | don't claim a card younger than this, measured from card creation; default `0` (no filter) |
| `discuss_with` | `list[str]` | `[ "anyone" ]` or members, `[ "alice", "me" ]`: claim a card on first sight (afkd never commented) or when an allowed author comments after afkd last did; default unset |

afkd's own `every` (the gap between two checks for work, default `30s`, a range `2m~3m`
jitters) and `max_attempts` (retries per card, default `1`) are written beside these, as
for every kind that claims its work. The first three are the fields of a `trello.Account`,
which every slot is passed. The settings that were named `pick_from`, `require_member`,
`require_label` and `without_label` are refused as unknown, like any other name the plugin
does not declare.

The service's slots are code ([reference §10.3](https://afkd.sh/docs/reference/#103-slots)), each
passed the run (all but `on_claim`, which runs before one exists), the `trello.Account` the
credential settings build, the claimed card, and after them the run's outcome — by position,
and a slot names every one of them, in order, and leaves its type to the kind:

| Slot                                        | Runs                                            |
|---------------------------------------------|-------------------------------------------------|
| `on_run proc(run, account, card)`           | the run itself                                  |
| `on_claim proc(account, card)`              | once the card is claimed, before the run        |
| `on_done proc(run, account, card, outcome)` | after a run that finished                       |
| `on_park proc(run, account, card, outcome)` | after a run that ended waiting on a human reply |
| `on_fail proc(run, account, card, outcome)` | after a run that failed                         |

`run` is an `afkd.Run` (`id`, `scratch_dir`) and `outcome` an `afkd.Outcome` (`duration`,
`error`). `account` is the [`trello.Account`](#reading-trello-through-a-trelloaccount) of the
service's own `api_key`, `token` and `base_url`. `card` is a **`trello.Card`**, the plugin's
handle for the card, the same handle [`trello.cards`](#the-reads) and
[`trello.card`](#the-reads) hand back:

| Field              | Type           | What it is                                         |
|--------------------|----------------|----------------------------------------------------|
| `id`               | `str`          | the card's short link, `Re7bJz1g`                  |
| `key`              | `str`          | `trello:<Trello's 24-character id>`, for every card, claimed or read |
| `number`           | `int`          | Trello's `idShort`, the number in the card's address |
| `name`, `url`      | `str`          | the card's name and its address on trello.com      |
| `description_file` | `str?`         | the path of the file holding the card's whole description, `nil` unless a claim or `trello.card` wrote it |
| `comments_file`    | `str?`         | the path of the file holding the card's comments as JSON, `nil` unless a claim or `trello.card` wrote it |
| `board`            | `str`          | the board's short link                             |
| `list`             | `str`          | the name of the list the card is in                |
| `labels`           | `list[str]`    | the names of the labels on the card                |
| `members`          | `list[str]`    | the usernames of the members on the card           |
| `due`              | `time.Time?`   | `nil` for a card with no due date                  |
| `due_complete`     | `bool`         | whether the due date is marked complete            |
| `archived`         | `bool`         | Trello's `closed`                                  |
| `created_at`, `last_activity_at` | `time.Time` | `created_at` from the card's id, as Trello's docs say |

A config passes a card around and compares it, but never builds one. The plugin reads every
field once the claim is won — after a parked card's `Awaiting Reply` badge has come off and
the claim comment is on it — and they hold for the whole run: `list` is where the claim
found the card, whatever `on_claim` then does, and `labels` leaves out a colour-only label,
which has no name. The `key` is the card's own, so a claimed card and the same card read
with `trello.cards` or `trello.card` are `==`; the claim comment and the list a card was
claimed from, which the key no longer carries, are the plugin's
[to keep](#the-claim-the-key-no-longer-carries).

**The description and the comments are files.** No reply carries a card's description or its
comments, whatever their length, so nothing of either is ever cut. A claim and a
`trello.card` write the description byte for byte to
`<state directory>/cards/<card id>/description.md` and the comments to `comments.json` beside
it, and the handle's `description_file` and `comments_file` are their absolute paths. Each
read of the card rewrites both, and they stay after the run, so a post-run slot can still
read or hash them: a config that compares a card's description between two reads compares
the file's, which does not move as the card's other content grows. `comments.json` is a JSON
array, oldest first, of `{"id", "author", "author_name", "body", "at"}`: the comment's id,
its author's Trello id and display name, its text, and when it was posted as RFC 3339 UTC.
A claim and `trello.card` both write every comment the card has, the claim comment among
them, reading past Trello's 1000 to the oldest. The paths are `nil` from `trello.cards`, from
every write, and from a plugin afkd gave no state directory. A claim that cannot write the
files is given back, as one whose card cannot be read is: its claim comment is deleted, a
parked card is badged again, the service log says what could not be written, and the beat
is idle. A `trello.card` that cannot write them returns an `.err`.

afkd runs a slot's statements in the order they are written, and each call it makes is one
request to the plugin, which does it through the account it is passed first. A call is one of
the [reads](#the-reads) or [writes](#the-writes) below and nothing else: the plugin refuses
any other name with `no action `…``. A card is passed as a `trello.Card` and nothing else:
`trello.update_card(account, list="Review")`, with no card, or a call passed another
plugin's handle, is refused when the config loads.

A `<member>`, in a call or a setting, is a username or **`"me"`**, Trello's own alias for
the member the plugin's credentials authenticate as; it cannot name a real member, since a
Trello username is at least three characters long. `add_member` and `remove_member`
default it to `"me"`, so `trello.add_member(account, card)` adds that member.

**When Trello cannot be reached.** A slot's call that Trello could not be reached for, or
answered with a 429 or a 5xx, is tried again within the call's deadline, bar a `POST` Trello
may have carried out, as [**Retries**](#writing-trello-through-a-trelloaccount) says. A call
that still fails is refused: the slot sees an `.err` and decides, and nothing is queued or
retried in the background. The plugin's own notes, the `[afkd-attempt]` notes of a failed
attempt, the `[afkd-ran]` watermark and a discuss service's backstop comment, are posted once
(a 429 is waited out); one Trello does not take is said in one line in the service log, naming
the card and the quoted comment, and **lost**. A watermark that is lost prunes none of the
earlier ones, since the newest of them is the boundary the next run reads. A finish whose
release does not land is not lost: it is held, and afkd releases it on a later beat, as
[below](#where-it-differs-from-the-built-in).

**Files on the card.** A comment holds at most 16 384 characters, so a plan, a review or a
patch goes on the card as a file. `trello.create_attachment` reads the file at `path` when
the slot calls it and uploads it under `name`, at most 10 MiB; a file it cannot read, or a
larger one, is an `.err`. `trello.attachments` lists the card's files and links, oldest first,
and `trello.download_attachment` writes one file to an absolute path, through a temp file
beside it, so the path never holds half a download; it does not create the path's directory.
A link, or a file over 10 MiB, is refused. To fetch the newest file of a name, download the
last one of that name in the list. Both paths must be absolute, since the plugin does not run
in the slot's `work_dir`.

```conf
import "@afkd/trello"

develop :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    "REPLACE_ME"
  token      "REPLACE_ME"
  claim_from "Up for Grabs"

  on_claim proc(account, card) {
    match trello.attachments(account, card) {
      Ok(held) => {
        for att in held {
          if att.name == "plan.md" {
            match trello.download_attachment(account, att, "/srv/acme/widgets/earlier-plan.md") {
              Ok() => { }
              Err(e) => fail("trello.download_attachment: #{e.message}")
            }
          }
        }
      }
      Err(e) => fail("trello.attachments: #{e.message}")
    }
  }
  on_fail proc(run, account, card, outcome) {
    match trello.create_attachment(account, card, "#{run.scratch_dir}/plan.md", name="plan.md") {
      Ok(_) => { }
      Err(e) => fail("trello.create_attachment: #{e.message}")
    }
    match trello.create_comment(account, card, "the attempt failed; its plan is attached as plan.md") {
      Ok(_) => { }
      Err(e) => fail("trello.create_comment: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Files on the card.** The files a card holds arrive with the claim, in the run's `task/`
folder: when the plugin wins the claim it downloads every upload the card carries and every
file Trello hosts that its description and comments link, each at most 10 MiB, and
`task/README.md` links each by its relative path, `![shot.png](<shot.png>)`, instead of the
Trello url. An upload no text links is listed under a closing `## Files` section. The
card's own two files come with the claim too, as `task/description.md` and
`task/comments.json`, and the brief ends with a section that says so; no download is ever
named either, nor `README.md`. A file that cannot be downloaded never fails the claim: its
README link keeps the Trello url, the service log says why, and the agent can fetch it with
`download_attachment.py`. The downloads live in the plugin's own state
directory until the unit finishes or is released, and are deleted then; with no state
directory nothing is downloaded and every link stays Trello's. The credential is sent only to
trello.com and the `base_url`'s origin, so a link to anywhere else is never fetched.

**Repeating a call.** The label and member writes are idempotent, so a retried card cannot
fault on its own slots: `add_label` and `add_member` on a card that carries the label or the
member send nothing and answer the card as it is, and `remove_label` and `remove_member`
against a card that never carried it do the same. A label or a member the board does not have
is an `.err` naming the ones it has, either way: `add_label` **never creates a label**.
`update_card` with a `list`, an `at` or an `after` is positional rather than additive — it
re-lists the card at the target's `Top` or `Bottom`, or right below the `after` card — so two
moves leave the card wherever the last one put it.

**Cadence.** The plugin checks the board for work the moment the service starts, then
`every` after each check that claimed nothing or whose card failed; a card run to a finish
is followed by the next check at once. It fires for cards in `claim_from`'s lists; a
service works **one card at a time, to completion**, and `max_attempts` bounds the retries
per card. The slots move, complete, or archive the card as work starts, finishes, or fails.

**Intake.** `claim_from` names one list or several, `claim_from "To Do"` or
`claim_from "Ideas", "To Do"`. The poll goes through them in the order written, each from
the top, and claims the first card that passes every gate below; the gates mean the same in
every list. A name the board has no list for fails the poll, naming it. A card whose run
crashed, whose `on_claim` failed or whose finish could not be delivered goes to the bottom
of the list it was claimed from, so a card that keeps crashing cannot starve the head of the
queue. For a parked card claimed again once answered, that is the list it sat in when it is
one of `claim_from`'s, and otherwise the first. A card afkd hands back because its service
stopped or reloaded before the run started keeps its list and its place: only its claim
comment is deleted. The one exception is a parked card claimed again outside `claim_from`,
which goes to the first `claim_from` list.

By default the poll claims the first card it comes to, the head of the first list that
holds one. With
`only_members` set, it claims the **first eligible** card instead — the first one a named
member is already on, any one of the members listed being enough — so an unassigned card at
the top of the list does not block the ones under it. `only_labels` is the label mirror: it
claims only cards carrying **every** label it names, by exact name, and composes with
`only_members` (both must hold), so a grooming service and an implementer can share one
list — the implementer building only the labelled cards. `skip_labels` is the negative
gate — a card carrying any of the named labels is left in place (a lighter opt-out than
unassigning or moving lists), and it accepts one or many labels; **skip wins** over
`only_labels`, so a card carrying both a required and an excluded label is skipped. `min_age` is the one gate about **time** rather
than card content: a card younger than it is left alone — long enough for a human to finish
typing one — and, like the others, it *skips* rather than blocks, so a brand-new card at the
top does not hold up the settled ones under it. Age is measured from the card's
**creation** and nothing else: a comment or an edit on an old card does not reset it, and
`min_age` never delays a `discuss_with` tail. The gate is evaluated at claim time only, and
it is not the claim lock.

```conf
import "@afkd/trello"

implement :: service(trello) {
  board        "https://trello.com/b/REPLACE_ME/board"
  api_key      "REPLACE_ME"
  token        "REPLACE_ME"
  claim_from   "To Do"
  only_members [ "me" ]
  only_labels  [ "ready" ]
  skip_labels  [ "blocked", "needs design — ask 陳大文" ]
  min_age      10m

  on_claim proc(account, card) {
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
    match trello.remove_label(account, card, "ready") {
      Ok(_) => { }
      Err(e) => fail("trello.remove_label: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Grooming.** With `discuss_with` set, a card is claimed on **first sight** — afkd has never
commented on it, so a freshly-assigned card with a description and **no comments** is
groomed on the next poll (assignment is the opt-in) — or, once afkd has spoken, when its
**tail** (the comments posted after afkd's own last comment on that card) carries a comment
from an allowed author. `discuss_with [ "anyone" ]` allows any author but afkd itself;
`discuss_with [ "alice", "bob" ]` allows only those named members (resolved the same
`"me"`-or-username way as `only_members`, with afkd's own member always excluded, and a
list naming `"anyone"` beside a member reading it as a username); on first sight the
allow-list does not apply — both fire the moment the card is seen. This turns a card into a
comment-driven back-and-forth in place, with no list moves: it **fires on first sight**,
then **goes quiet** after afkd comments, and **re-fires** only when an allowed author
comments again after afkd's last word — several human comments in one tail collapse into a
single turn. The allow-list only gates *re*-firing after afkd's first comment. The tail
boundary is decided by comment **author**, not marker text, so a comment posted as afkd
never re-fires the card — with one exception, afkd's own **claim marker**, which is the
lease rather than speech: one left behind by a run whose release never reached the board
would otherwise become the boundary and silently stop the card being picked at all.
Omitting the key leaves the claim path unchanged; `anyone` is an explicit value, not the
same as omitting it. Every turn ends with afkd as the last speaker: if the agent posts
nothing, the plugin posts one terse backstop comment so the card does not re-fire on the
next poll.

```conf
import "@afkd/trello"

groom :: service(trello) {
  board        "https://trello.com/b/REPLACE_ME/board"
  api_key      "REPLACE_ME"
  token        "REPLACE_ME"
  claim_from   "Ideas"
  discuss_with [ "alice", "bob" ]

  on_claim proc(account, card) {
    match trello.add_member(account, card) {
      Ok(_) => { }
      Err(e) => fail("trello.add_member: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

A board whose lists are all worked alike needs one service for all of them: `claim_from`
names each list, and this one discusses every card where it sits, in either list, with no
moves.

```conf
import "@afkd/trello"

discuss :: service(trello) {
  board        "https://trello.com/b/REPLACE_ME/board"
  api_key      "REPLACE_ME"
  token        "REPLACE_ME"
  claim_from   "Midsommarpyssel", "Årsmötesdag 🎬"
  discuss_with [ "anyone" ]

  work_dir "/srv/acme/videos"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**The clarification gate.** A run on a card has a third outcome between finish and fail:
when the card is too ambiguous to build — or its premise does not hold at all — the agent
can **ask first**. Give an agent the `@afkd/trello/trello` skill (see
[above](#name-the-skill)); its **ask** action posts the agent's
message on the card and writes the marker `park` into the run's scratch dir
(`$AFKD_SCRATCH_DIR`). The plugin reads that marker at the end of the run and *parks* the
card instead of failing it: it adds the `Awaiting Reply` label, releases the claim, and
**moves nothing** — the card keeps its place, its list, and its unspent attempts. `on_fail`
does not run, no `[afkd-attempt]` marker goes up, and the poll goes on to the next card. The
label is managed by the plugin itself, so the gate holds with no `on_park` slot; `on_park`
is only for extras (an `on_park` slot that calls `trello.update_card(account, card, list="Discussion")` for a board
that wants parked cards gathered somewhere).

The badge is also how afkd **finds the card again**. Once a beat, before it reads
`claim_from`, the plugin asks the board which of its open cards carry `Awaiting Reply`; a
badged card whose thread has gained a comment afkd did not write, newer than afkd's own last
word, is claimed again right there — wherever it sits on the board, ahead of anything queued
— the badge comes off, and the reply arrives under **New comments** in the fresh brief. Put
back, it returns to that list when `claim_from` names it, and to the first list otherwise. A
badged card nobody has answered is left alone **in any list, `claim_from` included** — the
list scan steps over it, whichever service parked it — so it waits for an answer, or for
the badge to be taken off by hand. Badge it with a `skip_labels` name to veto it; archive it
and it stops being scanned at all. An idle beat costs exactly one extra board request.

A parked card goes back to the **service that parked it** — any instance of it, so a pool
copy resumes what its base asked, and no other service's sweep takes it. A card parked by a
service you have since renamed or removed is nobody's, so it is picked up by whoever can
take it, with one line in the log naming the service that let go of it. While the service
that parked a card is still configured, no other service takes that card, **in any list** —
dragging it into another service's `claim_from` changes nothing. Answer the question, or take
the badge off by hand.

**Stop the run at the ask, yourself.** The marker is read whatever signal the run ended
with, but the engine does not halt the workflow for you. A single-step workflow needs no
gate — the run ends at the ask. A **multi-step** one must gate the rest on the marker, so
nothing runs past the question:

```conf
import "ai:claude"
import "std:fs"
import "@afkd/trello"

// The agent the service below calls. Minimal, so this snippet validates on its own.
builder :: agent(claude) {
  model  "sonnet"
  skills "@afkd/trello/trello"
}

widgets :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    "REPLACE_ME"
  token      "REPLACE_ME"
  claim_from "To Do"

  on_claim proc(account, card) {
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }

  jail     unconfined
  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    match ask builder("build the card; ask through the trello skill if unclear") {
      Ok(_) => { }
      Err(e) => fail(e.message)
    }
    if fs.is_file("#{run.scratch_dir}/park") { fail("parked: awaiting a human reply") }
    // reviewer / commit steps below never run when the agent asked
  }
}
```

The `fail` aborts the run; the plugin reclassifies that fault into the park. The scratch dir
is **outside** any `with git.worktree(…)` copy, so the marker survives the copy being torn
down and agent, gate, and plugin all name the same file.

**The badge is a lock**, held by the service that parked the card — it is the findability
too, but only its holder takes it off. A parked card that stays in `claim_from` is not
claimed again until a human answers it: the sweep takes it back once there is a reply, and
until then neither the sweep nor the list scan touches it. A service whose `on_claim` moves
the card out of `claim_from`, as the example below does with
`trello.update_card(account, card, list=…)`, gets the same result and keeps parked cards
gathered in one place. A human who drags an unanswered badged card back into the parking
service's own `claim_from` changes nothing: it is still left alone until it is answered.

```conf
import "std:duration"
import "@afkd/trello"

widgets :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    "REPLACE_ME"
  token      "REPLACE_ME"
  claim_from "To Do"

  on_claim proc(account, card) {
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }
  on_done proc(run, account, card, outcome) {
    match trello.update_card(account, card, list="Review", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }
  on_fail proc(run, account, card, outcome) {
    match trello.update_card(account, card, list="Backlog", at=Bottom) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }
  on_park proc(run, account, card, outcome) {
    match trello.create_comment(account, card, "parked after #{duration.to_str(outcome.duration)} — waiting on you") {
      Ok(_) => { }
      Err(e) => fail("trello.create_comment: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Talking to a run in progress.** Everything above happens *between* runs: the brief is a
snapshot taken at claim time, so a comment posted while the agent is working would be
invisible to the run it is about — and on a board whose `on_done` archives the card,
invisible for good. afkd closes that window for every service, with no setting: it asks the
plugin for the claimed card's comments every 25-35 s for the extent of the run, and once
more when the last agent stops, and hands any new one to the agent **that is already
working**, as another turn in the same conversation. Nothing in the block asks for it:

```conf
import "@afkd/trello"

widgets :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    "REPLACE_ME"
  token      "REPLACE_ME"
  claim_from "To Do"
  every      2m~3m

  on_claim proc(account, card) {
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }
  on_done proc(run, account, card, outcome) {
    match trello.update_card(account, card, list="Done", at=Bottom, due_complete=true) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
    match trello.archive_card(account, card) {
      Ok(_) => { }
      Err(e) => fail("trello.archive_card: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

Every delivered message is **also appended to the run's `task/README.md`**, so the next agent of a
multi-agent run reads the correction in the task itself, and a retry keeps it. Comments are
delivered once each, oldest-first, attributed exactly as a brief's `## New comments` section
is; afkd's own comments and claim markers are never delivered back, and the comments the
brief was built from are never delivered again. Cost: one comment read every 25-35 s **per
running card**, plus one at the end of each run, and nothing at all while no run is in
flight. All of this is afkd's own mid-run watch; the plugin only reads the thread for it.

## Reading Trello through a `trello.Account`

A config reads a whole board: its cards, one card, a card's comments, checklists, check items
and attachments, the member the token acts as, the boards it reaches, and a board's lists,
labels and members, and it saves an attachment to a path. Each read takes a `trello.Account`
first, the credential it reaches Trello with, and reaches Trello through nothing else: no read
takes a service's settings, so it reads the same from an interval service's run, from another
plugin's service and from a `service(trello)`'s slots. Called outside the plugin's own
services, a read is a child afkd starts for that one call.

```conf
import "std:env"
import "svc:interval"
import "@afkd/trello"

ACME :: trello.Account{ api_key: env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset"), token: env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset") }

standup :: service(interval) {
  every    1h
  work_dir "/srv/acme/widgets"

  on_run proc(run) {
    match trello.cards(ACME, "https://trello.com/b/REPLACE_ME/board", list=[ "Review", "Blocked" ], without_labels=[ "Hold" ], members=[ "me" ], limit=20) {
      Ok(cards) => {
        for card in cards {
          $ echo #{card.id} #{card.list} #{card.name}
          if card.due != nil && !card.due_complete {
            $ echo #{card.id} is due and not done
          }
        }
      }
      Err(e) => fail("trello.cards: #{e.message}")
    }
  }
}
```

### `trello.Account`

A struct the plugin declares, built as `trello.Account{ … }`:

| Field      | Type                                | What it is                                      |
|------------|-------------------------------------|-------------------------------------------------|
| `api_key`  | `str`, secret                       | the Trello app's key                            |
| `token`    | `str`, secret                       | the token the calls act with                    |
| `base_url` | `str = "https://api.trello.com/1"`  | a stand-in's address in tests                   |

- An empty `api_key` or `token` makes every call an `.err` naming the field, `cards:
  acct.token is empty`, before anything is sent. Two accounts are two `Account` values, used
  side by side.
- `"me"` is resolved once per account and kept, for as long as the process that answers the
  calls lives, since Trello allows only 100 requests to `/1/members` per 900 seconds. A
  service's trigger child answers every call made in its slots, so it asks once per account;
  a call made outside a service is a child of its own, which asks once.
- The credential is sent only to `base_url`'s origin and, for a download, to trello.com,
  where Trello's own attachments live. A link to anywhere else is never fetched.

### The handles

Every handle is sent with every field, filled: one that may hold nothing is `T?` and `nil`
when it does, and a list with nothing in it is empty. Its `key` is `trello:<Trello's id>`, bar
two, so a handle read twice, or claimed and read, or written and read, is `==`, and a read or
a write finds the object by it.

| Handle              | Fields |
|---------------------|--------|
| `trello.Card`       | `id` (the short link), `key`, and the fields [above](#servicetrello-intake) |
| `trello.Comment`    | `id` (Trello's id for the action), `card` (the card's short link), `body`, `author: str?` (a username), `created_at: time.Time`, `edited_at: time.Time?` |
| `trello.Checklist`  | `id` (Trello's id), `card`, `name`, `items: list[str]` (the items' names, in order) |
| `trello.Check_Item` | `id` (Trello's id), `card`, `checklist` (its id), `name`, `done: bool` |
| `trello.Attachment` | `id` (Trello's id), `card`, `name`, `url`, `bytes: int?`, `mime_type: str?`, `created_at: time.Time`, `is_upload: bool` (a file Trello holds, not a link) |
| `trello.Board`      | `id` (the short link), `name`, `url`, `archived: bool` |
| `trello.List`       | `id` (Trello's id), `name`, `board` (the short link), `archived: bool` |
| `trello.Label`      | `id` (Trello's id), `name` (`""` for a colour-only label), `color: str?`, `board` |
| `trello.Member`     | `id` (the username), `full_name` |

An **attachment's key** is `trello:<card id>/<attachment id>` and a **check item's** is
`trello:<card id>/<item id>`, the two keys that hold two ids: Trello has no route to either
outside its card, and a handle crosses the wire as its `id` and `key` alone, so
`download_attachment` could reach the file, and `update_check_item` the item, by nothing else.
A card's comment, and a checklist, is found by its own id alone.

### The reads

| Call                                                | Gives |
|-----------------------------------------------------|-------|
| `trello.card(acct, id)`                             | the `trello.Card` whose short link or Trello id is `id`, the same handle `cards` hands back for it but with its `description_file` and `comments_file` written; a card Trello has none of is an `.err` naming the id |
| `trello.cards(acct, board, ~filters…)`              | `list[trello.Card]` of the board matching every filter given, list by list in the board's order, each list top to bottom. The plugin reads the whole board, paging past Trello's 1000 cards, then filters, orders and cuts at `limit` |
| `trello.comments(acct, card, ~limit = 200)`         | `list[trello.Comment]`: the newest `limit` (1 to 1000), oldest first, paging Trello's actions with `before` |
| `trello.checklists(acct, card)`                     | `list[trello.Checklist]`, in the card's order |
| `trello.check_items(acct, card)`                    | `list[trello.Check_Item]`, checklist by checklist, each in order |
| `trello.attachments(acct, card)`                    | `list[trello.Attachment]`, oldest first, files and links |
| `trello.download_attachment(acct, attachment, to)`  | nil; saves an uploaded file of at most 10 MiB to the absolute path `to` through a temp file beside it, sending the `Authorization` header Trello's download asks for |
| `trello.me(acct)`                                   | the `trello.Member` the token acts as |
| `trello.boards(acct)`                               | `list[trello.Board]` the token can reach, open ones |
| `trello.lists(acct, board)`                         | `list[trello.List]`, open ones, in the board's order |
| `trello.labels(acct, board)`                        | `list[trello.Label]`, all of them: Trello gives 50 unless asked, so the plugin asks for 1000 |
| `trello.members(acct, board)`                       | `list[trello.Member]` |

A **board** is named by its address or its short link, `"https://trello.com/b/Re7bJz1g/widgets"`
or `"Re7bJz1g"`; a card, a comment, a checklist or an attachment is passed as the handle a read
gave back, or the card a service claimed; a **list** or a **label** by its name on the board,
and a **member** by username or `"me"`, each matched exactly. `trello.card(acct, id)` takes the
card's short link or its Trello id as a string, for a card whose handle a config does not hold.

### `trello.cards`'s filters

All are named-only and may be left out.

| Filter             | Type            | Keeps |
|--------------------|-----------------|-------|
| `list`             | `list[str]`     | cards in any of these lists |
| `labels`           | `list[str]`     | cards carrying every one |
| `without_labels`   | `list[str]`     | cards carrying none |
| `members`          | `list[str]`     | cards any of these members is on, `"me"` allowed |
| `include_archived` | `bool = false`  | archived cards and the cards of archived lists too |
| `limit`            | `int = 100`     | the first of them, 1 or more; a `limit` past the board's size keeps every card |

- A list, label or member the board has none of is an `.err` naming the ones there are,
  `cards: the board has no label named "Hold"; its labels are "afkd/ready", "Problem"`. A list
  name two lists share is an `.err` listing their ids, `cards: 2 lists are named "Doing" (ids
  <id>, <id>); name one of them by renaming the other`. Both are found before any card is
  read. An archived list is named only with `include_archived`.
- A filter that names nothing is refused rather than read as keeping nothing, ``cards: `list`
  is empty; leave it out to keep every card``, and so is a `limit` below 1. A `comments`
  `limit` is refused outside 1 to 1000.
- A card with only a colour-only label has no label names, so `labels` never matches it and
  `without_labels` never excludes it.

### Refusals

Every read is done or refused: `.ok` means Trello answered, and an `.err` carries one
sentence, which names the call.

- An empty `api_key` or `token`: `cards: acct.api_key is empty`.
- A board Trello does not have: `lists: no board "Nowhere1" on this account: trello read
  board: board returned status 404`; a card, `card: no card "Tcio5968" on this account:
  trello read card: board returned status 404`, or an attachment it does not have likewise.
- A handle this plugin did not hand out, such as a key of another shape: `comments: card
  Re7bJz1g has a key this plugin did not hand out: <key>`.
- `download_attachment` of a link, `attachment "the spec" is a link to https://example.com/spec,
  not a file Trello holds`, of a file over 10 MiB, `attachment "huge.bin" is 10485761 bytes,
  over the 10 MiB the plugin fetches`, to a path that is not absolute, or to one it cannot
  write: each before or without a partial file.
- A reply over afkd's 8 MiB for one call. `cards` and `comments` say which `limit` to lower,
  `cards: the reply comes to 8912345 bytes, over afkd's 8 MiB for one call; lower limit`, and
  every other read says that its reply is too large.

**Retries.** A read is done now or refused; nothing is queued. A request Trello answers
with a 429 is tried again, and so is one that could not be sent, since the name lookup or
the connection failed. One Trello answers with a 5xx, or whose connection, once made, breaks
or times out before Trello answers, is tried again at most eight times; an answer cut off
partway is refused at once. Each wait is the largest of the
`x-rate-limit-*-interval-ms` headers the answer carries, or, when there is none, one
second, then two, doubling, and never more than ten seconds. A 429 and a request that
could not be sent are tried again until one goes through. A wait that would end past the
call's deadline, 585 seconds, is not taken: the call is refused with the last answer or
failure it got. The [writes](#writing-trello-through-a-trelloaccount) are retried as a read
is, except that a `POST` Trello may have received is not sent again.

### Two accounts, and from a slot

A read called in a slot passes an account: the `account` the slot is passed, built from the
service's own settings, or one a config builds, so two accounts, one per Trello, are read
side by side:

```conf
import "std:env"
import "@afkd/trello"

ACME   :: trello.Account{ api_key: env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset"), token: env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset") }
GLOBEX :: trello.Account{ api_key: env.get("GLOBEX_TRELLO_API_KEY") ?? fail("GLOBEX_TRELLO_API_KEY is unset"), token: env.get("GLOBEX_TRELLO_TOKEN") ?? fail("GLOBEX_TRELLO_TOKEN is unset") }

develop :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset")
  token      env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset")
  claim_from "Up for Grabs"

  on_claim proc(account, card) {
    match trello.comments(account, card, limit=50) {
      Ok(comments) => {
        for comment in comments {
          $ echo #{comment.author ?? "nobody"}: #{comment.body}
        }
      }
      Err(e) => fail("trello.comments: #{e.message}")
    }
    match trello.attachments(ACME, card) {
      Ok(files) => {
        for file in files {
          if file.is_upload {
            match trello.download_attachment(ACME, file, "/srv/acme/widgets/#{file.name}") {
              Ok() => { }
              Err(e) => fail("trello.download_attachment: #{e.message}")
            }
          }
        }
      }
      Err(e) => fail("trello.attachments: #{e.message}")
    }
    match trello.boards(GLOBEX) {
      Ok(reachable) => {
        for other in reachable {
          $ echo #{other.id} #{other.name}
        }
      }
      Err(e) => fail("trello.boards: #{e.message}")
    }
    match trello.update_card(account, card, list="In Progress", at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.update_card: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

The `card` a call is passed may be the one the service claimed or one a read handed back:
both are `trello:<card id>`.

### The claim the key no longer carries

A claimed card's key was `<card id>#<claim comment id>`, with the list it was claimed from
after a second `#` when `claim_from` names several. It is `trello:<card id>` now, the key a read
of the card hands out, so the two are one handle. The claim comment, which a release deletes,
and the list the card returns to are the plugin's own **record**, kept in memory and, when afkd
names the plugin a directory to keep state in, in a file there, `claims/<card id>.json`,
written before the poll's reply and removed once the claim is finished or released. A process
afkd restarts reads it back, so a card claimed from a later list still returns to that list,
and a key an older release journaled, `card#claim` or `card#claim#list`, is still released as
it was. A card a 0.17 release claimed and left a record for is released from that record by
the `trello:<card id>` key, and a claim it renewed is recognised as live by its last edit.

A claim comment the plugin gives up and cannot delete — Trello did not answer after a lost
race or a failed read, or when the claim was released — would keep every service off the card
for an hour. The plugin remembers it by its comment id, in `dropped-claims/<comment id>.json`
in that directory, or in memory when there is none, and each poll tries the delete again
before it searches for a card, so the card can be claimed in that same poll. The claim is
forgotten once it is deleted or found already gone, or an hour after it was given up. Only
that one comment is deleted, so a claim posted since stays.

A `trello:` key whose record is gone — the directory is not kept, or the card was claimed
before the record was — is released by a rule that holds without one: an `[afkd-claim]`
comment on the card posted by the member the token acts as is deleted only when it has gone
an hour unrenewed, so nobody holds it, and never when it carries this process's current claim
owner; a claim by any other member is kept; and the card goes to the bottom of the
`claim_from` list it sits in, or the first. A claim renewed within the hour may be the live
claim of another machine on the same account, so it is left to age out, even when the process
before this one posted it. A delete that fails here is not remembered. **Give each afkd
process its own Trello account**: one account is one identity to the kind, which reads every
comment by the token's member as afkd's own in the brief, the feedback delta and the
backstop alike.

## Writing Trello through a `trello.Account`

A config also writes a board through an account: files a card, edits its description, moves
a card no run claimed, puts a label or a member on a card, ticks a checklist item, rewrites or
deletes a comment. Each write takes a `trello.Account` first, as a read does, and reaches
Trello through nothing else, so it works the same from any service's slots or run. Each is
done now or refused, never queued, and gives back what it made or changed, read back the way
the reads read it: the handle it answers is `==` to the one `trello.card`, `trello.cards`,
`comments`, `checklists`, `check_items` or `attachments` hands back. The four deletes give nil.

### The writes

| Call                                                          | Gives |
|---------------------------------------------------------------|-------|
| `trello.create_card(acct, board, list, name, ~description, ~at, ~after, ~labels, ~members, ~due)` | the `trello.Card` made |
| `trello.update_card(acct, card, ~name, ~description, ~list, ~at, ~after, ~due, ~due_complete)` | the `trello.Card` as Trello now holds it; `at` or `after` places it in its list, the new one or the one it is in; a card moved to another list with neither lands at the top |
| `trello.archive_card(acct, card)`, `trello.unarchive_card(acct, card)` | the `trello.Card`, `archived` set or unset |
| `trello.delete_card(acct, card)`                              | nil; Trello deletes the card for good, with its comments and attachments |
| `trello.add_label(acct, card, label)`                         | the `trello.Card` with the board's label named `label` on it; one the card carries already is left, and one the board lacks is an `.err` |
| `trello.remove_label(acct, card, label)`                      | the `trello.Card` without the label; one the card lacks is left |
| `trello.add_member(acct, card, ~member = "me")`               | the `trello.Card` with the board member `member` — a username, or `"me"` — on it |
| `trello.remove_member(acct, card, ~member = "me")`            | the `trello.Card` without the member |
| `trello.create_comment(acct, card, body)`                     | the `trello.Comment` made |
| `trello.update_comment(acct, comment, body)`                  | the `trello.Comment`, rewritten |
| `trello.delete_comment(acct, comment)`                        | nil |
| `trello.create_checklist(acct, card, name, ~items)`           | the `trello.Checklist`, its items unticked, in the order given |
| `trello.delete_checklist(acct, checklist)`                    | nil |
| `trello.create_check_item(acct, checklist, name, ~at)`        | the `trello.Check_Item` made |
| `trello.update_check_item(acct, item, ~name, ~done)`          | the `trello.Check_Item`, renamed or ticked |
| `trello.delete_check_item(acct, item)`                        | nil |
| `trello.create_attachment(acct, card, path, ~name)`           | the `trello.Attachment` made, from the file at the absolute path `path`, read when called, at most 10 MiB, named `name` or the file's own name |
| `trello.delete_attachment(acct, attachment)`                  | nil |

| Parameter                | Type              | Notes |
|--------------------------|-------------------|-------|
| `board`                  | `str`             | the board's address or short link |
| `list`                   | `str`             | a list's name on the card's board (in `create_card`, on `board`) |
| `name`                   | `str`             | the card's, the checklist's or the item's name |
| `description`, `body`    | `str`             | markdown, at most 16 384 characters; `""` empties a description |
| `at`                     | `Top`, `Bottom`   | the place in the list or the checklist; left out, `Bottom` in `create_card` and `create_check_item`, and in `update_card` the place the card has unless it moves list, and then `Top`; not with `after` |
| `after`                  | `str`             | in `create_card` and `update_card`, a card's id or short link: the card lands right below it in the list it is made in or moved to, or last when that card is last; not with `at`, and refused for a card that is not an open card of that list |
| `items`                  | `list[str]`       | the new checklist's items' names |
| `done`                   | `bool`            | whether the item is ticked |
| `label`                  | `str`             | the name of a label on the card's board |
| `labels`                 | `list[str]`       | names on the board |
| `member`                 | `str = "me"`      | the username of a member of the card's board, or `"me"` |
| `members`                | `list[str]`       | usernames, or `"me"`, of members of the board |
| `due`                    | `time.Time?`      | left out, it leaves the due date; `nil` clears it |
| `due_complete`           | `bool`            | whether the due date is marked complete |

A write changes only what it is passed: `update_card` sends one request holding the fields
given, and with none given sends none and answers the card as it is, as `update_check_item`
does with neither `name` nor `done`. A `due` is written to the millisecond, and reads back to
it.

- **A name is matched exactly.** A list, label or member the board has none of is an `.err`
  naming the ones there are, `add_label: the board has no label named "Hold"; its labels are
  "afkd/ready", "Problem"`, and a name several of them share is an `.err` listing their ids,
  `create_card: 2 labels are named "dup" (ids <id>, <id>); name one of them by renaming the
  other`. `create_card` resolves its list, every label and every member, `"me"` through the
  token's own username, before it sends anything, and `update_card` resolves a new `list` on
  the card's own board. No label is ever created: a label the board lacks is an `.err`.
- **Labels and members on a card** are put on and taken off by the card's own board: `add_label`
  and `add_member` read the card's labels or members, send the one request only when the card
  lacks the label or the member, and read the card back; `remove_label` and `remove_member`
  send it only when the card has it. What is already as asked is `.ok` with the card, and no
  write is sent.
- **A description or a body past Trello's 16 384 characters** is an `.err` before anything is
  sent, counted in characters: `create_card: description is 16385 characters, over the 16384
  Trello takes`.
- **Another member's comment.** Trello lets a token edit and delete only its own comments, so
  `update_comment` and `delete_comment` on another member's are an `.err` in Trello's own
  words: `trello update comment: board returned status 401: unauthorized permission
  requested`. A refusal of any write keeps what Trello said when it said something.
- **`create_checklist` makes its items one by one**, in the order given. An item Trello
  refuses leaves the checklist as far as it got, and the `.err` names the checklist and how
  many of its items were made, `create_checklist: checklist "Acceptance" (<id>) was made on
  card Re7bJz1g with 2 of its 4 items, then: …`.
- **A write that landed but could not be read back** is an `.err` that says so, `the card was
  written, but reading it back failed: …`; the write is not undone.
- A handle this plugin did not hand out, or one of another kind, a path that is not absolute,
  a file Trello cannot take, an empty `api_key` or `token`: each an `.err` before any request
  that writes, as for a read.

**Retries.** A write is done now or refused; nothing is queued, so a write the plugin cannot
finish is the config's to see and decide on. A request Trello answers with a 429, or one that
could not be sent since the name lookup or the connection failed, is tried again on every
verb, `POST` too, since Trello did nothing with it. The wait is what Trello's
`x-rate-limit-*-interval-ms` headers name or, when there is none, one second, then two,
doubling, and never more than ten seconds, for as long as the wait ends before the call's
deadline, 585 seconds; past it the write is refused with the last answer or failure it got.
A 5xx, or a connection that, once made, breaks or times out before Trello answers, is tried
again at most eight times on a `PUT`, a `DELETE` and the reads that check what was written, and **never on a
`POST`**, which Trello may already have carried out: either one on `create_card`,
`create_comment`, `create_checklist`, `create_check_item`, `create_attachment`, `add_label`
or `add_member` is refused at once, and Trello carries none of them out twice. For the same
reason a `POST` follows no redirect: one answered to it refuses the write. The TLS
handshake is part of the connection, so one that fails is tried again on every verb.

```conf
import "std:env"
import "svc:interval"
import "@afkd/trello"

ACME  :: trello.Account{ api_key: env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset"), token: env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset") }
BOARD :: "https://trello.com/b/REPLACE_ME/board"

planner :: service(interval) {
  every    1h
  work_dir "/srv/acme/widgets"

  on_run proc(run) {
    match trello.create_card(ACME, BOARD, "Backlog", "Part 1: the schema", description="Split off from the plan.", labels=[ "afkd/ready" ], members=[ "me" ], at=Top) {
      Ok(card) => {
        match trello.create_checklist(ACME, card, "Acceptance", items=[ "migration runs", "rollback tested" ]) {
          Ok(_) => { }
          Err(e) => fail("trello.create_checklist: #{e.message}")
        }
        match trello.create_comment(ACME, card, "filed from the plan at #{run.scratch_dir}") {
          Ok(note) => {
            match trello.update_comment(ACME, note, "filed from the plan") {
              Ok(_) => { }
              Err(e) => fail("trello.update_comment: #{e.message}")
            }
          }
          Err(e) => fail("trello.create_comment: #{e.message}")
        }
        match trello.update_card(ACME, card, list="Doing", at=Bottom) {
          Ok(_) => { }
          Err(e) => fail("trello.update_card: #{e.message}")
        }
        match trello.create_attachment(ACME, card, "#{run.scratch_dir}/plan.md", name="plan.md") {
          Ok(_) => { }
          Err(e) => fail("trello.create_attachment: #{e.message}")
        }
      }
      Err(e) => fail("trello.create_card: #{e.message}")
    }
  }
}
```

A sweep that archives, once a day, the cards of `Klart` nothing has touched for a week:

```conf
import "std:env"
import "std:time"
import "svc:daily"
import "@afkd/trello"

ACME  :: trello.Account{ api_key: env.get("TRELLO_API_KEY") ?? fail("TRELLO_API_KEY is unset"), token: env.get("TRELLO_TOKEN") ?? fail("TRELLO_TOKEN is unset") }
BOARD :: "https://trello.com/b/REPLACE_ME/board"

sweep :: service(daily) {
  at "04:00"

  on_run proc(run) {
    match trello.cards(ACME, BOARD, list=[ "Klart" ]) {
      Ok(done) => {
        for card in done {
          if time.since(card.last_activity_at) > 168h {
            match trello.archive_card(ACME, card) {
              Ok(_) => { }
              Err(e) => fail("trello.archive_card #{card.id}: #{e.message}")
            }
          }
        }
      }
      Err(e) => fail("trello.cards: #{e.message}")
    }
  }
}
```

A claiming service that files a follow-up card when a run fails, in the `Backlog` of the
failed card's board, naming it and the run:

```conf
import "std:duration"
import "@afkd/trello"

develop :: service(trello) {
  board      "https://trello.com/b/REPLACE_ME/board"
  api_key    "REPLACE_ME"
  token      "REPLACE_ME"
  claim_from "Up for Grabs"

  on_fail proc(run, account, card, outcome) {
    match trello.create_card(account, "https://trello.com/b/REPLACE_ME/board", "Backlog", "Follow up: #{card.name}", description="Run #{run.id} failed after #{duration.to_str(outcome.duration)}: #{card.url}", labels=[ "Problem" ], at=Top) {
      Ok(_) => { }
      Err(e) => fail("trello.create_card: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, account, card) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

## What breaks

0.18 finishes moving what a slot does to a card onto calls that take a `trello.Account`, and
the plugin's own retry queue goes with the actions it served. A config written for 0.17 or
earlier changes as follows; `afk validate` refuses a call to an action that is gone and a
setting that was renamed.

- **The ten actions are gone**, and a config calling one is refused when it loads. Each has a
  call in place of it, which takes the account its slot is passed first and returns a result:

  | Removed                                   | Use                                                              |
  |-------------------------------------------|------------------------------------------------------------------|
  | `trello.move_to(card, "<list>", at=.top)` | `trello.update_card(account, card, list="<list>", at=Top)`       |
  | `trello.comment(card, "<text>")`          | `trello.create_comment(account, card, "<text>")`                 |
  | `trello.add_label(card, "<name>")`        | `trello.add_label(account, card, "<name>")`, which no longer creates the label |
  | `trello.remove_label(card, "<name>")`     | `trello.remove_label(account, card, "<name>")`                   |
  | `trello.add_member(card, <member>)`       | `trello.add_member(account, card, member=<member>)`              |
  | `trello.remove_member(card, <member>)`    | `trello.remove_member(account, card, member=<member>)`           |
  | `trello.mark_complete(card)`              | `trello.update_card(account, card, due_complete=true)`           |
  | `trello.archive(card)`                    | `trello.archive_card(account, card)`                             |
  | `trello.attach(card, "<path>", "<name>")` | `trello.create_attachment(account, card, "<path>", name="<name>")` |
  | `trello.fetch_attachment(card, "<name>", "<to>")` | `trello.attachments(account, card)`, then `trello.download_attachment(account, att, "<to>")` for the newest of the name |

  A call is a read, a write, or refused as `no action`; the plugin answers no other.
- **A call is done or refused, never queued.** The background queue that retried an action
  Trello could not take, and the `[afkd-attempt]` notes and `[afkd-ran]` watermark with it, is gone: a slot
  sees the `.err` and decides, and a note or watermark Trello does not take is said in one log
  line and lost. A card whose finish could not release its claim is still held for afkd to
  release.
- **`trello.Card` has no `title`**; it is the card's `name`.
- **`add_label` no longer creates a label.** A label the board lacks is an `.err` naming the
  ones it has; make it on Trello first.
- **The settings are renamed.** `pick_from` is `claim_from`, `require_member` is
  `only_members` (a list: any one on the card is enough), `require_label` is `only_labels`
  and `without_label` is `skip_labels`; the old names are refused as unknown. `claim_from` is
  required. `every` and `max_attempts` are afkd's own and are written beside them.
- **The kind is `intake` in the manifest.** A config still writes `service(trello)`; only a
  tool that names the kind, such as a `hello` written by hand, has to say `intake`.
- **The skill's scripts are renamed** for the operation they do, one script each:
  `list_cards.py` is `cards.py`, `list_comments.py` is `comments.py`, `list_checklists.py` is
  `checklists.py`, `check_item.py` is `check_items.py`, `list_attachments.py` is
  `attachments.py`, `list_labels.py` is `labels.py`, `list_lists.py` is `lists.py`,
  `post_comment.py` is `create_comment.py`, `post_attachment.py` is `create_attachment.py`,
  `fetch_attachment.py` is `download_attachment.py`, `move_card.py` is `update_card.py` (its
  `--above` and `--below` are `--at top` and `--at bottom`) and `read_description.py` is
  `card.py`, which reads the whole card as `trello.card` does. `ask.py` is unchanged.

## Where it differs from the built-in

The plugin speaks afkd's plugin wire rather than living inside afkd, and the wire shapes a
few things. Each is deliberate, and none changes what a config means.

- **afkd runs the slots.** The built-in ran its lifecycle blocks itself, in a fixed order
  and inside its own claim and finish. Here a slot is code afkd runs in the order it is
  written, and each call is one request to the plugin, sent once the plugin's own claim or
  finish has landed: `on_claim` after the claim is won, and the post-run slot after the claim
  is released — so a card moved by `on_done` is, for a moment, unclaimed in its old list.
  afkd retries no slot's call; the plugin retries only the requests a call sends to Trello.
- **`me`, not `self`.** The member the credentials authenticate as is `"me"` in a call or a
  setting — Trello's own alias for it — where the built-in reserved the word `self`; a
  member call left without one adds or removes that member.
- **Some settings are refused when the service starts, not at `afk validate`.** afkd types
  the settings against the plugin's manifest before the plugin ever runs. What it cannot
  see — a list that names nothing, a `min_age` that is a range — the plugin refuses when it
  is greeted, in the built-in's own words, and the service ends there.
- **An undelivered finish is held for afkd to release.** When the plugin cannot finish a
  card — the park's badge or owner marker, or the claim's release, does not land — the
  built-in keeps the claim and its reaper finishes it on a later beat. The plugin answers
  afkd's `finish` with `held`, and afkd does the same: it keeps the claim and asks the
  plugin to release it on a later beat, which replays what is owed.
- **No stop mid-claim.** The built-in abandons a claim a shutdown lands in the middle of;
  the plugin cannot see afkd stop, so it finishes the claim, and afkd hands the unit
  straight back with a release. The card ends where the built-in leaves it.
- **One reply is at most 64 KiB.** The description is never on the line: it is in its own
  file. A brief longer than the line is handed over whole as `task/README.md`, from a file
  the plugin writes into its own task-files folder, so the agent gets the description and the
  newest comments however long they are. It is cut only when afkd sends no `state_dir` or the
  file cannot be written, and then with a note at the end that says what was cut and where
  the rest is: the card's whole description and comments are in `description.md` and
  `comments.json` when the card files were written, and otherwise it is not in the task
  folder; the note names no skill. A thread with more new comments than fit in one reply
  delivers the newest, and names the ones left out in the service log.
- **One poll scans for at most 20 seconds.** Each claim attempt waits three seconds for a
  rival's marker to show, so a scan that keeps losing races stops after seven and leaves the
  rest of the list for the next poll. And every call the plugin answers comes back within
  585 seconds, inside afkd's 600-second reply deadline: a 429 is waited out within it, and a
  board too slow to answer in that time is treated as if it were down.
- **afkd frames the brief as a plugin's.** A run's `task/README.md` opens `# Work item from plugin
  card Re7bJz1g` where the built-in's opens `# Work item from trello card Re7bJz1g`, and a
  comment delivered mid-run calls the card "this work item" rather than "this card".
- **The claim key is the card's.** The built-in journaled `card#claim[#list]`; the plugin
  journals `trello:<card id>` and keeps the claim comment and the list in a
  [record](#the-claim-the-key-no-longer-carries) of its own. A key the built-in or an older
  release journaled is still released, as it was.
- **One Trello account per afkd process.** Two afkd processes on one account are one
  identity to the plugin: a release with no record prunes each claim the account's member
  posted that has gone an hour unrenewed, but the releasing process's own.
