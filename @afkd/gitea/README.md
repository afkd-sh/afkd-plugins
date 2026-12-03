# `@afkd/gitea`

A **provider** plugin with two trigger kinds. [`service(gitea)`](#servicegitea-issues) turns
open issues on a Gitea repository — or every repository of an org — into afkd runs, and gives
the service's slots the actions that reflect progress back through each issue's assignee,
labels and state. [`service(gitea.pr)`](#servicegiteapr-pull-request-review) runs the review
loop on open pull requests: it fires whenever a human leaves feedback newer than the bot's
last word. It also ships the `gitea` skill an agent uses to answer the issue or the review:
open the pull request, post comments and attachments, and ask a question that parks the
issue until a human replies.

They are afkd's built-in Gitea triggers, moved out of afkd: the same keys, the same claim
markers on the issue or PR, the same claim-journal keys and session threads, the same run
environment and the same brief. A claim the built-in left on a live issue or PR is
recognised, renewed and released by the plugin, and the other way round, so switching from
one to the other strands nothing. The few places the plugin behaves differently are listed
[at the end](#where-it-differs-from-the-built-in). See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afkd install @afkd/gitea
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-gitea` binary, its `skills/` and the `LICENSE-MIT` and
`LICENSE-APACHE` texts, nothing else. Nothing is compiled on your host, and no Rust
toolchain is needed there. Installing by name needs **afkd 0.2.714 or newer**, the first
whose unit brief is the folder `task/`, where this plugin's `task/README.md` is framed;
with it, `afkd update @afkd/gitea` also moves a copy an older afkd built from source onto
the finished release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/gitea/Cargo.toml
$ tools/pack-release gitea /tmp/afkd-release @afkd/gitea/target/release/afkd-gitea
$ afkd install /tmp/afkd-release/afkd-gitea
```

Run it on **afkd 0.2.241 or newer**, the first that hands a slot the fields this plugin
sends with a claim: this is a manifest v2 plugin, which a
[config in the afk language](https://afkd.sh/docs/reference/) imports; afkd passes its slots the
claimed issue as a `gitea.Issue`, or the pull request as a `gitea.Pull_Request`, and sends
each action a slot calls on one as a `call`. afkd 0.2.197 to 0.2.240 install and run it too,
but there a slot reading any field beyond `id` and `key` fails; an older afkd refuses the
manifest when it is installed.

The configs below are written in the afk language of **afkd 0.2.704 or newer**, the
first that writes a top-level agent as a block, `agent(claude) { … }`; an older afkd still
runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `gitea`:

```conf
import "afkd"
import "std:duration"
import "std:env"
import "@afkd/gitea"

GITEA_TOKEN :: env.get("GITEA_TOKEN") ?? fail("GITEA_TOKEN is unset")
BOT :: "autocoder"

task :: proc() {
  $ cat $AFKD_SCRATCH_DIR/task/README.md
}

develop :: service(gitea) {
  base_url "https://gitea.example.com"
  repo     "acme/widgets"
  token    GITEA_TOKEN
  every    1m~3m

  on_claim proc(issue: gitea.Issue) {
    _ = gitea.assign_me(issue)
    _ = gitea.add_label(issue, "afkd/working")
  }
  on_done proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) {
    _ = gitea.remove_label(issue, "afkd/working")
    _ = gitea.comment(issue, "Fixed in #{duration.to_str(outcome.duration)} by #{BOT}.")
    _ = gitea.close(issue)
  }
  on_park proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) {
    _ = gitea.comment(issue, "parked after #{duration.to_str(outcome.duration)}: waiting for a reply.")
  }
  on_fail proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) {
    _ = gitea.remove_label(issue, "afkd/working")
    _ = gitea.unassign(issue)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitea.Issue) { task() }
}

reviews :: service(gitea.pr) {
  base_url  "https://gitea.example.com"
  repo      "acme/widgets"
  token     GITEA_TOKEN
  author_me true
  every     2m~4m

  on_claim proc(pr: gitea.Pull_Request) { _ = gitea.pr_add_label(pr, "afkd/working") }
  on_done proc(run: afkd.Run, pr: gitea.Pull_Request, outcome: afkd.Outcome) {
    _ = gitea.pr_remove_label(pr, "afkd/working")
    _ = gitea.pr_comment(pr, "Round done in #{duration.to_str(outcome.duration)}.")
  }
  on_fail proc(run: afkd.Run, pr: gitea.Pull_Request, outcome: afkd.Outcome) { _ = gitea.pr_remove_label(pr, "afkd/working") }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, pr: gitea.Pull_Request) { task() }
}
```

The token comes from the daemon's environment, so it never sits in the file. Each action
names the item it acts on — the `issue` or `pr` its slot is passed — so it reads the same
wherever it is written, and a slot may act on another item than the one its run claimed.

## Name the skill

The skill is the plugin's own, so it is named with the plugin's name in front:

```conf
import "ai:claude"

// The agent a `service(gitea)` runs: the skill is what lets it answer the issue.
fixer :: agent(claude) {
  model  "sonnet"
  skills "@afkd/gitea/gitea"
}
```

Nothing hands it to an agent on its own; a `skills` list has to name it. It reads the
`GITEA_TOKEN`, `GITEA_BASE_URL`, `GITEA_REPO` and `GITEA_ISSUE_NUMBER` every
`service(gitea)` run carries. A `service(gitea.pr)` run carries `GITEA_PR_NUMBER` and
`GITEA_PR_BRANCH` (the PR's head branch, to fetch and check out) in place of
`GITEA_ISSUE_NUMBER`, and the bare PR number under `task/pr/number` in its scratch directory,
so the same skill reads and answers the PR.

## `service(gitea)` (issues)

Fires for open issues on a Gitea repository — or every repository of an org — and its slots
reflect progress back through the issue's assignee, labels, and state.

An issue is **up for grabs** when it is **assigned to the bot** — the user the `token`
authenticates as (e.g. a dedicated `autocoder` account) — *or* when it carries the optional
`source_label`. Assignment is the seamless path: point the bot's user at an issue and the
next poll picks it up, no label to remember. The `source_label` remains as a classic label
gate for those who want it; either signal suffices.

| Key            | Type           | Notes                                              |
|----------------|----------------|----------------------------------------------------|
| `base_url`     | `str`          | the Gitea instance base URL                        |
| `repo`         | `str`          | a single repository, `"owner/name"`; **exactly one** of `repo`/`org` |
| `org`          | `str`          | every repository of an org; **exactly one** of `repo`/`org` |
| `token`        | `str`          | personal access token; required                    |
| `source_label` | `str`          | optional label gate; alternative to assigning bot  |
| `discuss_with` | `list[str]`    | `[ "anyone" ]` or logins, `[ "alice", "bob" ]`: claim an issue on first sight (afkd never commented) or when an allowed author comments after afkd last did; default unset |
| `max_attempts` | `int`          | retries per issue; default `1`                     |
| `every`        | `duration`     | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

The last two are afkd's own, read by afkd for every kind that claims its work.

**Exactly one** of `repo` (a single `owner/name`) or `org` (every repo of an org) is
required — naming neither or both is refused when the service starts. The slots only manage
the issue's *status* — its assignee, labels, and state. The **claim** itself is a
`[afkd-claim]` marker comment the plugin posts and releases on its own; no slot holds or
releases it. afkd keeps that marker **alive while the run is**, asking the plugin to edit it
every few minutes, so a run past an hour still holds its issue and a second instance loses
the race rather than double-claiming it; only a marker nobody is renewing any more ages out.
Opening the PR and posting the reply comment are the **agent's** job, done through the
`@afkd/gitea/gitea` skill, not through slot actions.

**The claim label.** The plugin holds its re-pick gate in `afkd/claimed`: it adds the label
itself when a claim is won, and an issue carrying it is never picked up again (a human, or a
slot's `gitea.remove_label(issue, "afkd/claimed")`, removes it to retry). It **creates that
label** — and `afkd/awaiting-reply` — in the repository when they are missing, as plain
non-exclusive labels. Do not redefine either as an **exclusive** scoped label: Gitea strips
an exclusive label the moment another label in the same scope is added, so the gate would
vanish under your own `on_claim` and the issue would be claimed again on every poll. A
plugin that finds `afkd/claimed` already defined exclusive refuses to run and says so.

**Cadence.** The plugin checks the forge for open issues **assigned to the bot** (or
carrying `source_label`, if set) across a single `repo` or every repo of an `org` the moment
the service starts, then `every` after each check that claimed nothing or whose issue
failed; an issue run to a finish is followed by the next check at once. A service works
**one issue at a time, to completion**, and `max_attempts` bounds the per-issue retries.

```conf
import "afkd"
import "@afkd/gitea"

widgets :: service(gitea) {
  base_url "https://gitea.example.com"
  org      "acme"
  token    "REPLACE_ME"

  on_claim proc(issue: gitea.Issue) { _ = gitea.assign_me(issue) }
  on_done proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) { _ = gitea.close(issue) }
  on_fail proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) { _ = gitea.unassign(issue) }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitea.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**The clarification gate.** A run has a third outcome between finish and fail: when the
issue is too ambiguous to implement, the agent can **ask first**. Give an agent the
`@afkd/gitea/gitea` skill; its **ask** action posts the agent's questions on the issue and
writes the marker `park` into the run's scratch dir (`$AFKD_SCRATCH_DIR`). The plugin reads
that marker at the end of the run and *parks* the issue instead of failing it — drops the
claim, labels it `afkd/awaiting-reply`, removes the bot from the assignees, **without
closing it**. The label is managed by the plugin itself, so the gate holds even with no
`on_park` slot; `on_park` is only for extras (a custom label, say). A parked issue is
**re-claimed automatically on a later poll once a human replies** with a comment newer than
the bot's last word — a fresh run starts with the answer in its brief. The exchange repeats
until the agent has what it needs, then it proceeds to `on_done` as usual.

The marker lives in scratch, not the working dir, so the gate works the same in-repo and
under a `with git.worktree(…)` copy (scratch is outside the copy the engine tears down),
and a fresh scratch dir per attempt means no marker can outlive the run that wrote it. One
requirement remains:

- **Stop the run at the ask, yourself.** The marker parks the issue, but the engine does
  not halt the workflow for you — so in a multi-step workflow, gate the rest on the marker
  so nothing runs after the ask:

  ```conf
  import "afkd"
  import "ai:claude"
  import "std:duration"
  import "std:fs"
  import "@afkd/gitea"

  // The agent the service below calls. Minimal, so this snippet validates on its own.
  fixer :: agent(claude) {
    model  "sonnet"
    skills "@afkd/gitea/gitea"
  }

  widgets :: service(gitea) {
    base_url "https://gitea.example.com"
    repo     "acme/widgets"
    token    "REPLACE_ME"

    on_park proc(run: afkd.Run, issue: gitea.Issue, outcome: afkd.Outcome) {
      _ = gitea.comment(issue, "parked after #{duration.to_str(outcome.duration)} — waiting on you")
    }

    jail     unconfined
    work_dir "/srv/acme/widgets"
    on_run proc(run: afkd.Run, issue: gitea.Issue) {
      match ask fixer("fix the issue; run the gitea skill's ask action if unclear") {
        Ok(_) => { }
        Err(e) => fail(e.message)
      }
      if fs.is_file("#{run.scratch_dir}/park") { fail("parked: awaiting a human reply") }
      // reviewer / commit / PR steps below never run when the agent asked
    }
  }
  ```

  The `fail` aborts the run; the plugin reclassifies that fault into the park. A
  single-step workflow (the ask is the last thing) needs no guard — the run simply ends.

**Grooming.** Without `discuss_with`, an issue that stays assigned to the bot (or keeps its
`source_label`) is a candidate on **every** poll — so a run that finished cleanly re-fires,
and the bot ends up answering itself. `discuss_with` is the reply gate that stops that.
With it set, an issue is claimed on **first sight** — afkd has never commented on it, so a
freshly-assigned issue with a description and **no comments** is picked up on the next poll
(assignment is the opt-in) — or, once afkd has spoken, when its **tail** (the comments
posted after afkd's own last comment) carries a comment from an allowed author.
`discuss_with [ "anyone" ]` allows any author but the bot itself; `discuss_with [ "alice",
"bob" ]` allows only those Gitea logins (the bot's own login is struck from the list however
it is written, so it can never answer itself); on first sight the allow-list does not apply.
The tail boundary is decided by comment **author**, not marker text, so any comment posted
as the bot bounds it, and the whole tail is scanned — a drive-by comment from a disallowed
author cannot mask a still-unanswered allowed one. The retained replies are what the
regenerated brief hands the agent, filtered by the same allow-list.

Every gated turn ends with afkd as the last speaker: if the agent posts nothing during the
run, the plugin posts one terse backstop comment (`reviewed, nothing to add`, `awaiting a
human reply`, or `run did not complete: …`) so the issue does not re-fire on the next poll.
A comment a post-run slot calls for lands after that backstop — see
[below](#where-it-differs-from-the-built-in). Omitting the key leaves the claim path
unchanged — no comments are read at all outside the `afkd/awaiting-reply` re-arm above;
`[ "anyone" ]` is an explicit value, not the same as omitting it.

```conf
import "afkd"
import "@afkd/gitea"

groom :: service(gitea) {
  base_url     "https://gitea.example.com"
  repo         "acme/widgets"
  token        "REPLACE_ME"
  discuss_with [ "alice", "bob" ]

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitea.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Talking to a run in progress.** Everything above happens *between* runs: the brief is a
snapshot taken at claim time, so a comment posted while the agent is working would be
invisible to the run it is about — and on a repo whose `on_done` closes the issue, invisible
for good. afkd closes that window for every service, with no setting: it asks the plugin for
the claimed issue's comments every 25-35 s for the extent of the run, and once more when the
last agent stops, and hands any new one to the agent **that is already working**, as another
turn in the same conversation. Nothing in the block asks for it:

```conf
import "afkd"
import "@afkd/gitea"

widgets :: service(gitea) {
  base_url "https://git.example.com"
  repo     "acme/widgets"
  token    "REPLACE_ME"
  every    4m~6m

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitea.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

Every delivered message is **also appended to the run's `task/README.md`**, so the next agent of a
multi-agent run reads the correction in the task itself, and a retry keeps it. The agent
picks a delivered message up at its next tool boundary. Comments are delivered once each,
oldest-first, attributed exactly as a brief's `## New comments` section is; afkd's own
comments and `[afkd-claim]` markers are never delivered back. A comment that lands after the
last tick is picked up by the **run-end sweep** afkd makes before the post-run slot, and
earns the issue another round of the same fire. Cost: one comment read every 25-35 s **per
running issue**, plus one at the end of each run, and nothing at all while no run is in
flight. All of this is afkd's own mid-run watch; the plugin only reads the thread for it.

**Files on the issue.** A Gitea attachment is a link in an issue's markdown: an image
embedded `![shot.png](/attachments/<uuid>)`, any other file linked `[report.pdf](/attachments/<uuid>)`.
The files an issue's body and comments link arrive with the claim, in the run's `task/`
folder: the plugin downloads each attachment of this instance when it wins the claim — a
relative link, or an absolute one at the `base_url`'s own origin (such as the
`browser_download_url`), with or without the owner and repository before `attachments`, and
under the sub-path of an instance served at one, `https://host/gitea/` — and `task/README.md`
links each by its relative path, `![shot.png](<shot.png>)`, instead of the Gitea url. A file
only a comment links, which the brief does not carry, is listed in a closing `## Files`
section. Each file is fetched from `<base_url>/attachments/<uuid>` with the token, up to
10 MiB, and handed to afkd byte for byte. A file that cannot be downloaded never fails the
claim: its README link keeps the Gitea url, the service log says why, and the agent can fetch
it with the skill's `fetch_attachment.py`. The downloads live in the plugin's own state
directory until the unit finishes or is released, and are deleted then; an afkd that sends no
state directory gets no downloads, and every link stays Gitea's. The pull-request kind
downloads nothing.

## `service(gitea.pr)` (pull-request review)

Fires on open pull requests — optionally only the bot's own — and re-fires when a human
leaves feedback newer than the bot's last word, for an automated review loop.

| Key            | Type       | Notes                                                  |
|----------------|------------|--------------------------------------------------------|
| `base_url`     | `str`      | the Gitea instance base URL                            |
| `repo`         | `str`      | a single repository, `"owner/name"`; **exactly one** of `repo`/`org` |
| `org`          | `str`      | every repository of an org; **exactly one** of `repo`/`org` |
| `token`        | `str`      | personal access token; required                        |
| `author_me`    | `bool`     | restrict to the bot's own PRs; default `false`         |
| `max_attempts` | `int`      | retries per round; default `1`                         |
| `every`        | `duration` | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

`source_label` and `discuss_with` are not keys here, and the kind has no `on_park` slot.

**Cadence.** The plugin checks the forge for open PRs, optionally narrowed to the bot's own
via `author_me`, across a single `repo` or every repo of an `org`, the moment the service
starts, then `every` after each check that claimed nothing or whose round failed; a round
run to a finish is followed by the next check at once. Concurrency, retries, and the slots
behave as for `service(gitea)`.

**When a PR fires.** A PR is eligible when it carries **feedback newer than the bot's last
word**: the newest of the bot's own comments (by when they were last edited) and reviews
(by when they were submitted) is the watermark, and any other author's comment or review
after it is new feedback. A PR the bot has never spoken on counts all of its feedback as
new. Claim markers never count, the bot's own or a rival's. It is the agent's reply,
posted through the skill, that answers a round; until it does, the same feedback fires the
PR again on a later poll. The loop ends when a human merges or closes the PR, which drops
it from the open set — so there is no `gitea.pr_close(pr)` to call in `on_done`.

**The claim.** The same `[afkd-claim]` marker as `service(gitea)`, kept alive while the run
is and taken off the thread when it ends. The plugin adds `afkd/claimed` when it wins a PR,
and creates that label in the repository if it is missing (plain, never exclusive, as for
`service(gitea)`) — but here it is only **status**: the watermark, not the label, decides
whether a PR is claimed again, so the label stays on the PR between rounds and nothing
needs to remove it. There is no park and no clarification gate: a round either finishes
(`on_done`) or fails (`on_fail`).

**The brief.** A run's `task/README.md` names the PR and carries the new feedback, oldest first,
each item attributed to its author; a review appears as its id, for the agent to read with
the skill:

```markdown
Address review feedback on PR #7.

## New feedback

**陳大文:** the backoff never caps — see `retry.rs`

**carol:** (review 1042)
```

The comment watch works as for `service(gitea)`: afkd asks the plugin for the PR's comments
while a round runs, and the comments the brief was built from are never delivered again.

```conf
import "afkd"
import "@afkd/gitea"

reviews :: service(gitea.pr) {
  base_url  "https://gitea.example.com"
  repo      "acme/widgets"
  token     "REPLACE_ME"
  author_me true

  on_claim proc(pr: gitea.Pull_Request) { _ = gitea.pr_assign_me(pr) }
  on_done proc(run: afkd.Run, pr: gitea.Pull_Request, outcome: afkd.Outcome) { _ = gitea.pr_unassign(pr) }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, pr: gitea.Pull_Request) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

## Slots, handles and actions

Both kinds' slots are code ([reference §10.3](https://afkd.sh/docs/reference/#103-slots)), each passed
the run (all but `on_claim`, which runs before one exists), the claimed item, and after the
run its outcome — by position, and a slot writes every one of them, in order, each with its
type:
`on_claim proc(issue: gitea.Issue)` on `service(gitea)`, and
`on_done proc(run: afkd.Run, pr: gitea.Pull_Request, outcome: afkd.Outcome)` on `service(gitea.pr)`.

| Slot       | Passed               | `service(gitea)`                   | `service(gitea.pr)`             |
|------------|----------------------|------------------------------------|---------------------------------|
| `on_run`   | run, item            | the run itself                     | the run itself                  |
| `on_claim` | item                  | once the issue is claimed, before the run | once the PR is claimed, before the run |
| `on_done`  | run, item, outcome   | after a run that finished          | after a round that finished     |
| `on_park`  | run, item, outcome   | after a run that ended waiting on a human reply | —                  |
| `on_fail`  | run, item, outcome   | after a run that failed            | after a round that failed       |

`run` is an `afkd.Run` (`id`, `scratch_dir`) and `outcome` an `afkd.Outcome` (`duration`,
`error`). The item is the plugin's handle for it — a **`gitea.Issue`** on
`service(gitea)`, written `issue` in the examples here, and a **`gitea.Pull_Request`** on
`service(gitea.pr)`, written `pr`:

| Field    | Type           | `gitea.Issue` | `gitea.Pull_Request` | What it is                     |
|----------|----------------|:-------------:|:--------------------:|--------------------------------|
| `id`     | `str`          | ✓             | ✓                    | the number, `"7"`              |
| `key`    | `str`          | ✓             | ✓                    | afkd's claim key for it        |
| `title`  | `str`          | ✓             | ✓                    | its title                      |
| `url`    | `str`          | ✓             | ✓                    | its page on the forge          |
| `number` | `int`          | ✓             | ✓                    | its number in the repository   |
| `labels` | `list[str]`    | ✓             |                      | the names of its labels        |
| `branch` | `str`          |               | ✓                    | the PR's head branch           |

A config passes an item around and compares it, but never builds one. The plugin sends every
field with the claim, as the claiming poll read the item, and they hold for the whole run:
`labels` shows the issue's labels before the claim's own changes, so never the
`afkd/claimed` the claim adds.

afkd runs a slot's statements in the order they are written, and each action it calls is
one request to the plugin, which does it on the item the action is passed first, through
Gitea's native primitives. A config's types have no subtyping, so each kind has its own six:
`service(gitea)`'s take a `gitea.Issue`, and `service(gitea.pr)`'s — the same six, named
with a `pr_` in front — a `gitea.Pull_Request`:

| Action (`service(gitea)`)             | Action (`service(gitea.pr)`)          | Effect                                  |
|---------------------------------------|---------------------------------------|-----------------------------------------|
| `gitea.assign_me(issue)`              | `gitea.pr_assign_me(pr)`              | add the bot to the assignees (a human's stay) |
| `gitea.unassign(issue)`               | `gitea.pr_unassign(pr)`               | remove the bot from the assignees (a human's stay) |
| `gitea.add_label(issue, "<name>")`    | `gitea.pr_add_label(pr, "<name>")`    | add a named label; the repository must define it |
| `gitea.remove_label(issue, "<name>")` | `gitea.pr_remove_label(pr, "<name>")` | remove a named label; a name the repository does not define has nothing to remove |
| `gitea.close(issue)`                  | `gitea.pr_close(pr)`                  | close the issue or PR                   |
| `gitea.comment(issue, "<text>")`      | `gitea.pr_comment(pr, "<text>")`      | post a comment, verbatim; in a post-run slot, `#{outcome.duration}` interpolates how long the run took |

Passing the other kind's item — `gitea.comment(pr, "…")` in a `service(gitea.pr)` — or none
at all is refused when the config loads.

A plugin exposes no values, so a slot that names the bot in a comment or a label writes its
login as a constant of the config's own, `BOT :: "autocoder"`, or reads it with
`env.get("GITEA_BOT")`. `gitea.assign_me(issue)` assigns the token's own login without
naming it.

Each action returns a result, like any call: one the forge refused — a label the repository
does not define (Gitea silently ignores such a name rather than failing, and the plugin
turns that into an error), another 4xx — fails with the plugin's sentence. A failing
`on_claim` gives the issue back and fails the run; a failing post-run slot is logged and
changes nothing. afkd never retries a slot's action; the plugin retries what Gitea could not
take.

**When Gitea cannot be reached.** An action Gitea could not be reached for, or answered with
a 429 or a 5xx, is queued and the call answers ok, so the slot's next action still runs and
is queued behind it. The plugin retries the queue in the background, each issue's or pull
request's writes in the order they were asked for: the first retry 5 seconds after the
failure, the gap doubling to 5 minutes, for up to an hour. The plugin's own run-end writes —
the claim marker's release, the park and the `discuss_with` backstop — are retried the same
way, ahead of the post-run slot's actions. Every write queued is one line in the service
log; one given up is a loud line naming the issue or pull request and what was lost. The
queue is held in memory, so a plugin afkd ends names each write it still owes.

## Where it differs from the built-in

The plugin speaks afkd's plugin wire rather than living inside afkd, and the wire shapes a
few things. Each is deliberate, and none changes what a config means.

- **afkd runs the slots.** The built-in ran its lifecycle blocks itself, inside its own
  claim and finish. Here a slot is code afkd runs in the order it is written, and each
  action is one request to the plugin naming the item it acts on, sent once the plugin's
  own claim or finish has landed: `on_claim` after the claim is won, and the post-run slot
  after the claim marker is released and, on the `discuss_with` path, after the backstop —
  so a comment `on_done` posts lands after `reviewed, nothing to add` rather than standing
  it down. afkd retries no slot's action, so a post-run
  `gitea.remove_label(issue, "afkd/claimed")` that Gitea refuses, or that it could not be
  reached for within the hour the plugin retries it, leaves the re-pick gate on the issue
  for a human.
- **Some settings are refused when the service starts, not at `afkd validate`.** afkd types
  the settings against the plugin's manifest before the plugin ever runs. What it cannot
  see — both or neither of `repo`/`org`, a `discuss_with` that names nobody — the plugin
  refuses when it is greeted, in the built-in's own words, and the service ends there.
- **A park Gitea refused is released at once.** When the park's label swap cannot be
  carried out, the built-in holds the claim and releases it on its next poll. The plugin
  releases a park Gitea refused straight away — drops `afkd/claimed` and the marker — so
  the next poll retries the issue. The second time the same issue fails that way it is left
  claimed, for a human, exactly as the built-in does; both say so in the service log. A
  park Gitea could not be reached for is queued instead, like any write: the claim stays
  on until the park lands.
- **One reply is at most 64 KiB.** A brief longer than that is handed over whole as
  `task/README.md`, from a file the plugin writes into its own task-files folder, so the
  agent gets the body and the newest comments however long they are. It is cut only when
  afkd sends no `state_dir` or the file cannot be written, and then with a note at the end
  that says what was cut and that the rest is not in the task folder; the note names no
  skill. A thread with more new comments than fit in one reply delivers the newest, and
  names the ones left out.
- **One poll scans for at most 20 seconds.** afkd gives a plugin 60 seconds to answer a
  poll, so an org-wide scan against a slow forge stops after 20 and leaves the rest of the
  repositories for the next poll. And every call the plugin answers comes back within 45
  seconds: a forge too slow to answer in that time is treated as if it were down.
- **afkd frames the brief as a plugin's.** A run's `task/README.md` opens `# Work item from plugin
  unit acme/widgets#7`, a review round's too, where the built-in's named the vendor and the
  kind in place of `plugin unit` — and a comment delivered mid-run calls the issue or PR
  "this work item" rather than "this issue" or "this pull request".
