# `@afkd/github`

A **provider** plugin with two trigger kinds. [`service(github)`](#servicegithub-issues)
turns open issues on a GitHub repository into afkd runs, and gives the service's slots the
actions that reflect progress back through each issue's assignees, labels and state.
[`service(github.pr)`](#servicegithubpr-pull-request-review) re-fires a run on a pull
request each time a human leaves a comment or review newer than the bot's last word, for an
automated review loop. The plugin also ships the `github` skill an agent uses to answer the
issue or pull request: read and post comments, fetch the images pasted into it, and open a
pull request for the branch it committed. The images and files an issue or pull request
links arrive with the claim, already in the run's `task/` folder.

It is afkd's two built-in GitHub triggers, moved out of afkd: the same keys, the same claim
markers on the issue or pull request, the same claim-journal keys and session threads, the
same run environment and the same brief. A claim the built-in left on a live issue or pull
request is recognised, renewed and released by the plugin, and the other way round, so
switching from one to the other strands nothing. The few places the plugin behaves
differently are listed [at the end](#where-it-differs-from-the-built-in). See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afkd install @afkd/github
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-github` binary, its `skills/` and the `LICENSE-MIT` and
`LICENSE-APACHE` texts, nothing else. Nothing is compiled on your host, and no Rust
toolchain is needed there. Installing by name needs **afkd 0.2.714 or newer**, the first
whose unit brief is the folder `task/`, where this plugin's `task/README.md` is framed;
with it, `afkd update @afkd/github` also moves a copy an older afkd built from source onto
the finished release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/github/Cargo.toml
$ tools/pack-release github /tmp/afkd-release @afkd/github/target/release/afkd-github
$ afkd install /tmp/afkd-release/afkd-github
```

Run it on **afkd 0.2.241 or newer**, the first that hands a slot the fields this plugin
sends with a claim: this is a manifest v2 plugin, which a
[config in the afk language](https://afkd.sh/docs/reference/) imports; afkd passes its slots the
claimed issue as a `github.Issue`, or the pull request as a `github.Pull_Request`, and sends
each action a slot calls on one as a `call`. afkd 0.2.197 to 0.2.240 install and run it too,
but there a slot reading any field beyond `id` and `key` fails; an older afkd refuses the
manifest when it is installed.

The configs below are written in the afk language of **afkd 0.2.704 or newer**, the
first that writes a top-level agent as a block, `agent(claude) { … }`; an older afkd still
runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `github`:

```conf
import "afkd"
import "std:duration"
import "std:env"
import "@afkd/github"

GITHUB_TOKEN :: env.get("GITHUB_TOKEN") ?? fail("GITHUB_TOKEN is unset")
BOT :: "autocoder[bot]"

task :: proc() {
  $ cat $AFKD_SCRATCH_DIR/task/README.md
}

develop :: service(github) {
  repo         "acme/widgets"
  token        GITHUB_TOKEN
  source_label "afkd/ready"
  every        1m~3m

  on_claim proc(issue: github.Issue) {
    _ = github.assign_me(issue)
    _ = github.add_label(issue, "afkd/working")
  }
  on_done proc(run: afkd.Run, issue: github.Issue, outcome: afkd.Outcome) {
    _ = github.remove_label(issue, "afkd/working")
    _ = github.comment(issue, "Fixed in #{duration.to_str(outcome.duration)} by #{BOT}.")
    _ = github.close(issue)
  }
  on_fail proc(run: afkd.Run, issue: github.Issue, outcome: afkd.Outcome) {
    _ = github.remove_label(issue, "afkd/working")
    _ = github.unassign(issue)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: github.Issue) { task() }
}

reviews :: service(github.pr) {
  repo      "acme/widgets"
  token     GITHUB_TOKEN
  author_me true
  every     2m~4m

  on_claim proc(pr: github.Pull_Request) { _ = github.pr_add_label(pr, "afkd/reviewing") }
  on_done proc(run: afkd.Run, pr: github.Pull_Request, outcome: afkd.Outcome) {
    _ = github.pr_remove_label(pr, "afkd/reviewing")
    _ = github.pr_comment(pr, "Round done in #{duration.to_str(outcome.duration)}.")
  }
  on_fail proc(run: afkd.Run, pr: github.Pull_Request, outcome: afkd.Outcome) { _ = github.pr_remove_label(pr, "afkd/reviewing") }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, pr: github.Pull_Request) { task() }
}
```

The token comes from the daemon's environment, so it never sits in the file. Each action
names the item it acts on — the `issue` or `pr` its slot is passed — so it reads the same
wherever it is written, and a slot may act on another item than the one its run claimed.

## Name the skill

The skill is the plugin's own, so it is named with the plugin's name in front:

```conf
import "ai:claude"

// The agent a `service(github)` runs: the skill is what lets it answer the issue.
fixer :: agent(claude) {
  model  "sonnet"
  skills "@afkd/github/github"
}
```

Nothing hands it to an agent on its own; a `skills` list has to name it. It reads the
`GITHUB_TOKEN`, `GITHUB_HOST`, `GITHUB_REPO` and `GITHUB_ISSUE_NUMBER` every
`service(github)` run carries, and falls back to the bare issue number under
`task/issue/number` in the run's scratch directory. A `service(github.pr)` run carries
`GITHUB_PR_NUMBER` and `GITHUB_PR_BRANCH` (the PR's head branch) in place of the issue
number, and the bare number under `task/pr/number`; the skill reads and posts on the pull
request's conversation the same way.

## `service(github)` (issues)

Fires for open issues on a single GitHub repository, and its slots reflect progress back
through the issue's assignees, labels, and state. Its token stays with the plugin and the
run.

| Key            | Type       | Notes                                              |
|----------------|------------|----------------------------------------------------|
| `host`         | `str`      | optional; empty/`github.com` → the cloud API, any other host → GitHub Enterprise `…/api/v3` |
| `repo`         | `str`      | **required**: a single repository, `"owner/name"`  |
| `token`        | `str`      | personal access token (`Authorization: Bearer`); required |
| `source_label` | `str`      | optional; restrict to issues carrying this label   |
| `max_attempts` | `int`      | retries per issue; default `1`                     |
| `every`        | `duration` | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

The last two are afkd's own, read by afkd for every kind that claims its work.

There is no `org` key — a GitHub trigger polls a single `repo` (required, non-empty). A
`repo` that is not `owner/name` claims nothing. `author_me` is **not** a key here; it
belongs to [`service(github.pr)`](#servicegithubpr-pull-request-review). GitHub lists pull
requests among a repo's issues; the plugin passes them over, so a pull request carrying the
source label is never claimed as an issue. With `source_label` unset every open issue of
the repo is up for grabs; set, only the issues carrying it.

The slots only manage the issue's *status* — its assignees, labels, and state. The
**claim** itself is a `[afkd-claim]` marker comment the plugin posts and releases on its
own; no slot holds or releases it, and an issue a human is assigned to is still claimable
(a person is not a competing claimant). afkd keeps that marker **alive while the run is**,
asking the plugin to edit it every few minutes, so a run past an hour still holds its issue
and a second instance loses the race rather than double-claiming it; only a marker nobody is
renewing any more ages out.

**The claim label.** The plugin holds its re-pick gate in `afkd/claimed`: it adds the label
itself when a claim is won, and an issue carrying it is never picked up again (a human, or
a slot's `github.remove_label(issue, "afkd/claimed")`, removes it to retry). GitHub creates
a label the first time it is added to an issue, so there is nothing to define up front.

**Cadence.** The plugin checks the forge for open issues carrying `source_label` (if set)
the moment the service starts, then `every` after each check that claimed nothing or whose
issue failed; an issue run to a finish is followed by the next check at once. A service
works **one issue at a time, to completion**, and `max_attempts` bounds the per-issue
retries. There is no clarification gate and no `on_park`.

**Saying what happened.** A `github.comment(issue, …)` in `on_done`/`on_fail` can carry
the run's own facts, which afkd interpolates before the plugin sees the text: the
outcome's `#{outcome.duration}` and, once `outcome.error != nil` has narrowed it,
`#{outcome.error.message}`, and the run's `#{run.id}`.

```conf
import "afkd"
import "std:duration"
import "@afkd/github"

widgets :: service(github) {
  host  "ghe.example.com"
  repo  "acme/widgets"
  token "REPLACE_ME"

  on_done proc(run: afkd.Run, issue: github.Issue, outcome: afkd.Outcome) {
    _ = github.comment(issue, "Fixed in #{duration.to_str(outcome.duration)} — run #{run.id}.")
    _ = github.close(issue)
  }
  on_fail proc(run: afkd.Run, issue: github.Issue, outcome: afkd.Outcome) {
    if outcome.error != nil {
      _ = github.comment(issue, "Gave up after #{duration.to_str(outcome.duration)}: #{outcome.error.message}")
    }
    _ = github.unassign(issue)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: github.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Talking to a run in progress.** The brief is a snapshot taken at claim time, so a comment
posted while the agent is working would be invisible to the run it is about — and on a repo
whose `on_done` closes the issue, invisible for good. afkd closes that window for every
service, with no setting: it asks the plugin for the claimed issue's comments every 25-35 s
for the extent of the run, and once more when the last agent stops, and hands any new one to
the agent **that is already working**, as another turn in the same conversation. Nothing in
the block asks for it:

```conf
import "afkd"
import "@afkd/github"

widgets :: service(github) {
  repo  "acme/widgets"
  token "REPLACE_ME"
  every 4m~6m

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: github.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

Every delivered message is **also appended to the run's `task/README.md`**, so the next agent of a
multi-agent run reads the correction in the task itself, and a retry keeps it. Comments are
delivered once each, oldest-first; afkd's own comments and `[afkd-claim]` markers are never
delivered back. The issue claim reads no comments, so the first read takes the thread as it
stands as the baseline and delivers only what comes after. Cost: one comments read every
25-35 s **per running issue**, plus one at the end of each run, and nothing at all while no
run is in flight. All of this is afkd's own mid-run watch; the plugin only reads the thread
for it.

**Files on the issue.** What a person pastes or attaches to an issue is a link GitHub
hosts: an image as `<img … src="https://github.com/user-attachments/assets/…">` or as
`![…](…)`, any other file as `[name](https://github.com/user-attachments/files/…)`, and the
older `/<owner>/<repo>/files/…` and `/assets/…` paths and `user-images.githubusercontent.com`
images. The files the issue's body and comments link arrive with the claim, in the run's
`task/` folder: the plugin downloads each one when it wins the claim, byte for byte, and
`task/README.md` links each by its relative path, `<img alt="Image" src="Image.png">` or
`![shot.png](<shot.png>)`, instead of the GitHub url. An image whose name has no extension
(GitHub's alt text is just "Image") takes one from the response. The bare issue number is
`task/issue/number`, beside the downloads, so a link named `issue` (or `pr`) is downloaded
as `issue-2` (`pr-2`), never over that folder. The brief carries the
issue's body but no comment, so a file only a comment links is listed in a closing section
of the README, by its relative path too. The downloads live in the plugin's own state
directory until the unit finishes or is released, and are deleted then; with no state
directory nothing is downloaded and every link stays GitHub's. The token goes only to the
forge's own web host (`https://github.com`, or the host as configured), never to another
host and never on a redirect, so a link in an issue cannot pull it elsewhere. A file that
cannot be downloaded — a private repository's attachment that wants a browser session and
refuses a token, a file over 10 MiB, one deleted since — never fails the claim: its README
link keeps the GitHub url, the service log says why, and the agent can fetch it with the
skill's `fetch_attachment.py`.

## `service(github.pr)` (pull-request review)

Fires on open pull requests — optionally only the bot's own — and re-fires when a human
leaves feedback newer than the bot's last word, for an automated review loop.

| Key            | Type       | Notes                                              |
|----------------|------------|----------------------------------------------------|
| `host`         | `str`      | as for `service(github)`                           |
| `repo`         | `str`      | **required**: a single repository, `"owner/name"`  |
| `token`        | `str`      | personal access token; required                    |
| `author_me`    | `bool`     | restrict to the bot's own PRs; default `false`     |
| `max_attempts` | `int`      | retries per round; default `1`                     |
| `every`        | `duration` | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

`source_label` is **not** a key here.

**Cadence.** The plugin checks the forge for the repo's open pull requests, optionally
narrowed to the bot's own via `author_me`, the moment the service starts, then `every` after
each check that claimed nothing or whose round failed; a round run to a finish is followed
by the next check at once. Concurrency, retries, and the slots behave as for
`service(github)`.

**When a PR fires.** Feedback is read from the PR's conversation **comments** and its
**reviews**. A PR is eligible when it carries **feedback newer than the bot's last word**:
the newest of the bot's own comments (by when it was last edited) and reviews (by when it
was submitted) is the watermark, and any other author's comment touched after it, or review
submitted after it, is new feedback. A PR the bot has never spoken on counts all of it as
new. Claim markers never count, the bot's own or a rival's. It is the agent's reply,
posted through the skill, that answers a round; until it does, the same feedback fires the
PR again on a later poll. A `github.pr_comment(pr, …)` in `on_done` or `on_fail` is the bot
speaking too, so it answers the round as well. The loop ends when a human merges or closes
the PR, which drops it from the open set — so there is no `github.pr_close(pr)` to call in
`on_done`.

**The claim.** The same `[afkd-claim]` marker as `service(github)` — GitHub treats a pull
request as an issue, so the marker, the labels and the assignees go on the PR's own
conversation — kept alive while the run is and taken off the thread when it ends. The
plugin adds `afkd/claimed` when it wins a PR, but here it is only **status**: the
watermark, not the label, decides whether a PR is claimed again, so the label stays on the
PR between rounds and nothing needs to remove it. There is no park and no clarification
gate: a round either finishes (`on_done`) or fails (`on_fail`).

**The brief.** A run's `task/README.md` names the PR and carries the new feedback, oldest first,
each item attributed to its author; a review stands as its id:

```markdown
Address review feedback on PR #7.

## New feedback

**陳大文:** the backoff never caps — see `retry.rs`

**carol:** (review 2291)
```

The comment watch works as for `service(github)`: afkd asks the plugin for the PR's comments
while a round runs. The comments the brief was built from are never delivered again.

**Files on the pull request.** The files the PR's description and its conversation link are
downloaded when the claim is won, exactly as for [an issue](#servicegithub-issues): into the
run's `task/` folder, byte for byte, and deleted when the unit finishes or is released; the
token goes only to the forge's own web host; a file that cannot be downloaded is not fatal,
and keeps its GitHub link and a line in the service log. The bare PR number is
`task/pr/number`, beside the downloads, which a link named `pr` or `issue` never takes. The
brief carries only the new
feedback, so `task/README.md` links, by relative path, the files that feedback links, and
lists in a closing section the files only the description or an older comment links.

```conf
import "afkd"
import "@afkd/github"

reviews :: service(github.pr) {
  host      "github.com"
  repo      "acme/widgets"
  token     "REPLACE_ME"
  author_me true

  on_claim proc(pr: github.Pull_Request) {
    _ = github.pr_assign_me(pr)
    _ = github.pr_add_label(pr, "afkd/reviewing")
  }
  on_done proc(run: afkd.Run, pr: github.Pull_Request, outcome: afkd.Outcome) { _ = github.pr_remove_label(pr, "afkd/reviewing") }
  on_fail proc(run: afkd.Run, pr: github.Pull_Request, outcome: afkd.Outcome) {
    _ = github.pr_remove_label(pr, "afkd/reviewing")
    _ = github.pr_unassign(pr)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, pr: github.Pull_Request) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

## Slots, handles and actions

Both kinds' slots are code ([reference §10.3](https://afkd.sh/docs/reference/#103-slots)), each passed
the run (all but `on_claim`, which runs before one exists), the claimed item, and after the
run its outcome — by position, and a slot writes every one of them, in order, each with its
type:
`on_claim proc(issue: github.Issue)` on `service(github)`, and
`on_done proc(run: afkd.Run, pr: github.Pull_Request, outcome: afkd.Outcome)` on `service(github.pr)`.
Neither kind parks, so neither has `on_park`:

| Slot       | Passed             | Runs                                                       |
|------------|--------------------|------------------------------------------------------------|
| `on_run`   | run, item          | the run itself                                             |
| `on_claim` | item                | once the issue or pull request is claimed, before the run  |
| `on_done`  | run, item, outcome | after a run that finished                                  |
| `on_fail`  | run, item, outcome | after a run that failed                                    |

`run` is an `afkd.Run` (`id`, `scratch_dir`) and `outcome` an `afkd.Outcome` (`duration`,
`error`). The item is the plugin's handle for it — a **`github.Issue`** on
`service(github)`, written `issue` in the examples here, and a **`github.Pull_Request`** on
`service(github.pr)`, written `pr`:

| Field    | Type           | `github.Issue` | `github.Pull_Request` | What it is                    |
|----------|----------------|:--------------:|:---------------------:|-------------------------------|
| `id`     | `str`          | ✓              | ✓                     | the number, `"7"`             |
| `key`    | `str`          | ✓              | ✓                     | afkd's claim key for it       |
| `title`  | `str`          | ✓              | ✓                     | its title                     |
| `url`    | `str`          | ✓              | ✓                     | its page on GitHub            |
| `number` | `int`          | ✓              | ✓                     | its number in the repository  |
| `labels` | `list[str]`    | ✓              |                       | the names of its labels       |
| `branch` | `str`          |                | ✓                     | the pull request's head branch |

A config passes an item around and compares it, but never builds one. The plugin sends every
field with the claim, as the claiming poll read the item, and they hold for the whole run:
`labels` shows the issue's labels before the claim's own changes, so never the
`afkd/claimed` the claim adds.

afkd runs a slot's statements in the order they are written, and each action it calls is
one request to the plugin, which does it on the item the action is passed first. GitHub
assignment is additive, so `assign_me` and `unassign` add and remove only the bot; label
removal is by name (never GitHub's all-clearing `…/labels` path). A config's types have no
subtyping, so each kind has its own six: `service(github)`'s take a `github.Issue`, and
`service(github.pr)`'s — the same six, named with a `pr_` in front — a
`github.Pull_Request`:

| Action (`service(github)`)             | Action (`service(github.pr)`)          | Effect                                  |
|----------------------------------------|----------------------------------------|-----------------------------------------|
| `github.assign_me(issue)`              | `github.pr_assign_me(pr)`              | add the bot to the assignees            |
| `github.unassign(issue)`               | `github.pr_unassign(pr)`               | remove **only** the bot from the assignees (a human's stays) |
| `github.add_label(issue, "<name>")`    | `github.pr_add_label(pr, "<name>")`    | add a named label                       |
| `github.remove_label(issue, "<name>")` | `github.pr_remove_label(pr, "<name>")` | remove a named label (by name)          |
| `github.close(issue)`                  | `github.pr_close(pr)`                  | close the issue or pull request (`state=closed`) |
| `github.comment(issue, "<text>")`      | `github.pr_comment(pr, "<text>")`      | post a comment, verbatim; in a post-run slot, `#{outcome.duration}` interpolates how long the run took |

Passing the other kind's item — `github.comment(pr, "…")` in a `service(github.pr)` — or
none at all is refused when the config loads.

A plugin exposes no values, so a slot that names the bot in a comment or a label writes its
login as a constant of the config's own, `BOT :: "autocoder[bot]"`, or reads it with
`env.get("GITHUB_BOT")`. `github.assign_me(issue)` assigns the token's own login without
naming it.

Each action returns a result, like any call: one the forge refused — another 4xx, a token
without the scope — fails with the plugin's sentence. A failing `on_claim` gives the issue
back and fails the run; a failing post-run slot is logged and changes nothing. afkd never
retries a slot's action; the plugin retries what GitHub could not take.

**When GitHub cannot be reached.** An action GitHub could not be reached for, or answered
with a 429 or a 5xx, is queued and the call answers ok, so the slot's next action still runs
and is queued behind it. The plugin retries the queue in the background, each issue's or
pull request's writes in the order they were asked for: the first retry 5 seconds after the
failure, the gap doubling to 5 minutes, for up to an hour. The plugin's own run-end write —
the claim marker's release — is retried the same way, ahead of the post-run slot's actions.
Every write queued is one line in the service log; one given up is a loud line naming the
issue or pull request and what was lost. The queue is held in memory, so a plugin afkd ends
names each write it still owes.

## Where it differs from the built-in

The plugin speaks afkd's plugin wire rather than living inside afkd, and the wire shapes a
few things. Each is deliberate, and none changes what a config means.

- **afkd runs the slots.** The built-in ran its lifecycle blocks itself, inside its own
  claim and finish. Here a slot is code afkd runs in the order it is written, and each
  action is one request to the plugin naming the item it acts on, sent once the plugin's
  own claim or finish has landed: `on_claim` after the claim is won, and the post-run slot
  after the claim marker is released. afkd retries no slot's action, so a post-run
  `github.remove_label(issue, "afkd/claimed")` that GitHub refuses, or that it could not
  be reached for within the hour the plugin retries it, leaves the re-pick gate on the
  issue for a human.
- **Some settings are refused when the service starts, not at `afkd validate`.** afkd types
  the settings against the plugin's manifest before the plugin ever runs. What it cannot
  see — an empty `repo` — the plugin refuses when it is greeted, in the built-in's own
  words, and the service ends there.
- **The identity is looked up by whichever call needs it first.** A release unassigns the
  bot by its login, and afkd may ask for a release before it ever polls — after a restart,
  for a claim a crashed run left. If GitHub would not say who the token belongs to at
  `hello`, the release asks again; if it still cannot, the plugin writes nothing and afkd
  keeps the claim to ask again, as the built-in's reaper waits for the identity.
- **No stop mid-claim.** The built-in abandons a claim a shutdown lands in the middle of;
  the plugin cannot see afkd stop, so it finishes the claim, and afkd hands the unit
  straight back with a release. The issue or pull request ends where the built-in leaves
  it.
- **One reply is at most 64 KiB.** A brief longer than that is handed over whole as
  `task/README.md`, from a file the plugin writes into its own task-files folder — on a
  pull request's brief too. It is cut only when afkd sends no `state_dir` or the file
  cannot be written, and then with a note at the end that says what was cut and that the
  rest is not in the task folder; the note names no skill. A
  thread with more new comments than fit in one reply delivers the newest, and names the
  ones left out.
- **One poll scans for at most 20 seconds.** afkd gives a plugin 60 seconds to answer a
  poll, and each claim attempt waits three seconds for a rival's marker to show, so a scan
  that keeps losing races stops after seven and leaves the rest of the issues or pull
  requests for the next poll. And every call the plugin answers comes back within 45
  seconds: a forge too slow to answer in that time is treated as if it were down.
- **afkd frames the brief as a plugin's.** A run's `task/README.md` opens `# Work item from plugin
  unit acme/widgets#7`, a review round's too, where the built-in's named the vendor and the
  kind in place of `plugin unit` — and a comment delivered mid-run calls the issue or pull
  request "this work item" rather than "this issue" or "this pull request".
