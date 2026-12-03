# `@afkd/gitlab`

A **provider** plugin with two trigger kinds. [`service(gitlab)`](#servicegitlab-issues)
turns open issues on a GitLab project into afkd runs, and gives the service's slots the
actions that reflect progress back through each issue's assignees, labels and state.
[`service(gitlab.mr)`](#servicegitlabmr-merge-request-review) re-fires a run on a merge
request each time a human leaves a note newer than the bot's last word, for an automated
review loop. The plugin also ships the `gitlab` skill an agent uses to answer the issue or
merge request: read and post notes, fetch and post attachments, list the project's issues,
and open a merge request. The files an issue or merge request links as uploads arrive with
the claim, already in the run's `task/` folder.

It is afkd's two built-in GitLab triggers, moved out of afkd: the same keys, the same claim
markers on the issue or merge request, the same claim-journal keys and session threads, the
same run environment and the same brief. A claim the built-in left on a live issue or merge
request is recognised, renewed and released by the plugin, and the other way round, so
switching from one to the other strands nothing. The few places the plugin behaves
differently are listed [at the end](#where-it-differs-from-the-built-in). See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afkd install @afkd/gitlab
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-gitlab` binary, its `skills/` and the `LICENSE-MIT` and
`LICENSE-APACHE` texts, nothing else. Nothing is compiled on your host, and no Rust
toolchain is needed there. Installing by name needs **afkd 0.2.714 or newer**, the first
whose unit brief is the folder `task/`, where this plugin's `task/README.md` is framed;
with it, `afkd update @afkd/gitlab` also moves a copy an older afkd built from source onto
the finished release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/gitlab/Cargo.toml
$ tools/pack-release gitlab /tmp/afkd-release @afkd/gitlab/target/release/afkd-gitlab
$ afkd install /tmp/afkd-release/afkd-gitlab
```

Run it on **afkd 0.2.241 or newer**, the first that hands a slot the fields this plugin
sends with a claim: this is a manifest v2 plugin, which a
[config in the afk language](https://afkd.sh/docs/reference/) imports; afkd passes its slots the
claimed issue as a `gitlab.Issue`, or the merge request as a `gitlab.Merge_Request`, and
sends each action a slot calls on one as a `call`. afkd 0.2.197 to 0.2.240 install and run
it too, but there a slot reading any field beyond `id` and `key` fails; an older afkd
refuses the manifest when it is installed.

The configs below are written in the afk language of **afkd 0.2.704 or newer**, the
first that writes a top-level agent as a block, `agent(claude) { … }`; an older afkd still
runs the plugin, but refuses the examples when they load.

A config file uses the plugin by importing it, and then names it by its leaf, `gitlab`:

```conf
import "afkd"
import "std:duration"
import "std:env"
import "@afkd/gitlab"

GITLAB_TOKEN :: env.get("GITLAB_TOKEN") ?? fail("GITLAB_TOKEN is unset")
BOT :: "autocoder"

task :: proc() {
  $ cat $AFKD_SCRATCH_DIR/task/README.md
}

develop :: service(gitlab) {
  base_url     "https://gitlab.example.com"
  project      "group/widgets"
  token        GITLAB_TOKEN
  source_label "afkd::ready"
  every        1m~3m

  on_claim proc(issue: gitlab.Issue) {
    _ = gitlab.assign_me(issue)
    _ = gitlab.add_label(issue, "afkd::working")
  }
  on_done proc(run: afkd.Run, issue: gitlab.Issue, outcome: afkd.Outcome) {
    _ = gitlab.remove_label(issue, "afkd::working")
    _ = gitlab.comment(issue, "Fixed in #{duration.to_str(outcome.duration)} by #{BOT}.")
    _ = gitlab.close(issue)
  }
  on_fail proc(run: afkd.Run, issue: gitlab.Issue, outcome: afkd.Outcome) {
    _ = gitlab.remove_label(issue, "afkd::working")
    _ = gitlab.unassign(issue)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitlab.Issue) { task() }
}

reviews :: service(gitlab.mr) {
  base_url  "https://gitlab.example.com"
  project   "group/widgets"
  token     GITLAB_TOKEN
  author_me true
  every     2m~4m

  on_claim proc(mr: gitlab.Merge_Request) { _ = gitlab.mr_add_label(mr, "afkd::reviewing") }
  on_done proc(run: afkd.Run, mr: gitlab.Merge_Request, outcome: afkd.Outcome) {
    _ = gitlab.mr_remove_label(mr, "afkd::reviewing")
    _ = gitlab.mr_comment(mr, "Round done in #{duration.to_str(outcome.duration)}.")
  }
  on_fail proc(run: afkd.Run, mr: gitlab.Merge_Request, outcome: afkd.Outcome) { _ = gitlab.mr_remove_label(mr, "afkd::reviewing") }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, mr: gitlab.Merge_Request) { task() }
}
```

The token comes from the daemon's environment, so it never sits in the file. Each action
names the item it acts on — the `issue` or `mr` its slot is passed — so it reads the same
wherever it is written, and a slot may act on another item than the one its run claimed.

## Name the skill

The skill is the plugin's own, so it is named with the plugin's name in front:

```conf
import "ai:claude"

// The agent a `service(gitlab)` runs: the skill is what lets it answer the issue.
fixer :: agent(claude) {
  model  "sonnet"
  skills "@afkd/gitlab/gitlab"
}
```

Nothing hands it to an agent on its own; a `skills` list has to name it. It reads the
`GITLAB_TOKEN`, `GITLAB_BASE_URL`, `GITLAB_PROJECT` and `GITLAB_ISSUE_NUMBER` every
`service(gitlab)` run carries — `GITLAB_MR_NUMBER` and `GITLAB_MR_BRANCH` in place of the
issue number on a `service(gitlab.mr)` run — and falls back to the bare number under
`task/issue/number` or `task/mr/number` in the run's scratch directory.

## `service(gitlab)` (issues)

Fires for open issues on a single GitLab project, and its slots reflect progress back
through the issue's assignees, labels, and state. Its token stays with the plugin and the
run.

| Key            | Type       | Notes                                              |
|----------------|------------|----------------------------------------------------|
| `base_url`     | `str`      | optional; empty → `https://gitlab.com` (API under `/api/v4`) |
| `project`      | `str`      | **required**: a numeric id or a path-with-namespace (`group/widgets`) |
| `token`        | `str`      | personal/project access token (`PRIVATE-TOKEN`); required |
| `source_label` | `str`      | optional; restrict to issues carrying this label   |
| `max_attempts` | `int`      | retries per issue; default `1`                     |
| `every`        | `duration` | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

The last two are afkd's own, read by afkd for every kind that claims its work.

There is no `group`/org key — a GitLab trigger polls a single `project` (required,
non-empty). A path-with-namespace `project` is URL-encoded to its `:id`
(`group/widgets` → `group%2Fwidgets`); a numeric id passes through. With `source_label`
unset every open issue of the project is up for grabs; set, only the issues carrying it.

The slots only manage the issue's *status* — its assignees, labels, and state — through one
`PUT` per action. The **claim** itself is a `[afkd-claim]` marker note the plugin posts and
releases on its own; no slot holds or releases it, and an issue a human is assigned to is
still claimable (a person is not a competing claimant). afkd keeps that marker **alive
while the run is**, asking the plugin to edit it every few minutes, so a run past an hour
still holds its issue and a second instance loses the race rather than double-claiming it;
only a marker nobody is renewing any more ages out.

**The claim label.** The plugin holds its re-pick gate in `afkd::claimed`: it adds the
label itself when a claim is won, and an issue carrying it is never picked up again (a
human, or a slot's `gitlab.remove_label(issue, "afkd::claimed")`, removes it to retry).
GitLab creates a label the first time it is used, so there is nothing to define up front.

**Cadence.** The plugin checks the forge for open issues carrying `source_label` (if set)
the moment the service starts, then `every` after each check that claimed nothing or whose
issue failed; an issue run to a finish is followed by the next check at once. A service
works **one issue at a time, to completion**, and `max_attempts` bounds the per-issue
retries. There is no clarification gate and no `on_park`.

**Saying what happened.** A `gitlab.comment(issue, …)` in `on_done`/`on_fail` can carry
the run's own facts, which afkd interpolates before the plugin sees the text: the
outcome's `#{outcome.duration}` and, once `outcome.error != nil` has narrowed it,
`#{outcome.error.message}`, and the run's `#{run.id}`.

```conf
import "afkd"
import "std:duration"
import "@afkd/gitlab"

widgets :: service(gitlab) {
  project "4242"
  token   "REPLACE_ME"

  on_done proc(run: afkd.Run, issue: gitlab.Issue, outcome: afkd.Outcome) {
    _ = gitlab.comment(issue, "Fixed in #{duration.to_str(outcome.duration)} — run #{run.id}.")
    _ = gitlab.close(issue)
  }
  on_fail proc(run: afkd.Run, issue: gitlab.Issue, outcome: afkd.Outcome) {
    if outcome.error != nil {
      _ = gitlab.comment(issue, "Gave up after #{duration.to_str(outcome.duration)}: #{outcome.error.message}")
    }
    _ = gitlab.unassign(issue)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitlab.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

**Talking to a run in progress.** The brief is a snapshot taken at claim time, so a note
posted while the agent is working would be invisible to the run it is about — and on a
project whose `on_done` closes the issue, invisible for good. afkd closes that window for
every service, with no setting: it asks the plugin for the claimed issue's notes every
25-35 s for the extent of the run, and once more when the last agent stops, and hands any
new one to the agent **that is already working**, as another turn in the same conversation.
Nothing in the block asks for it:

```conf
import "afkd"
import "@afkd/gitlab"

widgets :: service(gitlab) {
  base_url "https://gitlab.example.com"
  project  "group/sub.group/widgets"
  token    "REPLACE_ME"
  every    4m~6m

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, issue: gitlab.Issue) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

Every delivered message is **also appended to the run's `task/README.md`**, so the next agent of a
multi-agent run reads the correction in the task itself, and a retry keeps it. Notes are
delivered once each, oldest-first; afkd's own notes and `[afkd-claim]` markers are never
delivered back. The issue claim reads no notes, so the first read takes the thread as it
stands as the baseline and delivers only what comes after. Cost: one notes read every
25-35 s **per running issue**, plus one at the end of each run, and nothing at all while no
run is in flight. All of this is afkd's own mid-run watch; the plugin only reads the thread
for it.

**Files on the issue.** What a person pastes or attaches to an issue is an upload GitLab
hosts: an image as `![screen_shot](/uploads/<secret>/screen_shot.png)`, any other file as
`[spec.pdf](/uploads/<secret>/spec.pdf)`, the secret 32 hexadecimal digits, and the link
either relative to the project, as GitLab writes it, or absolute on the instance
(`https://gitlab.example.com/group/widgets/uploads/<secret>/spec.pdf`, or
`…/-/project/<id>/uploads/…`). The files the issue's description and notes link arrive
with the claim, in the run's `task/` folder: the plugin downloads each one when it wins the
claim, byte for byte, and `task/README.md` links each by its relative path,
`![screen_shot](<screen_shot.png>)` or `[spec.pdf](<spec.pdf>)`, instead of the
`/uploads/` path. A file is named from its link's text; when that text has no extension —
GitLab's alt text for a pasted image is its bare name — the name takes the extension of the
upload's own filename, so the image above lands as `screen_shot.png`. The bare issue
number is `task/issue/number`, beside the downloads, so a link named `issue` (or `mr`, or
`README.md`) is downloaded as `issue-2` (`mr-2`, `README-2.md`), never over that folder or
the brief. The brief carries the issue's description but no note, so a file only a note
links is listed in a closing section of the README, by its relative path too. The
downloads live in the plugin's own state directory until the unit finishes or is released,
and are deleted then; with no state directory nothing is downloaded and every link stays
GitLab's. Each upload is fetched through the API,
`GET /api/v4/projects/:id/uploads/:secret/:filename`, which needs **GitLab 17.4 or newer**
and the **Guest** role or more on the project. The token goes only to the API, and never
on a redirect — a file GitLab hands to object storage is fetched from there with no
credential — and a link naming another host is never requested, so a link in an issue
cannot pull the token elsewhere. A file that cannot be downloaded — an instance older than
17.4, an upload deleted since, a file over 10 MiB — never fails the claim: its README link
keeps the GitLab path, the service log says why, and the agent can fetch it with the
skill's `fetch_attachment.py`.

## `service(gitlab.mr)` (merge-request review)

Fires on open merge requests — optionally only the bot's own — and re-fires when a human
leaves a note newer than the bot's last word, for an automated review loop.

| Key            | Type       | Notes                                              |
|----------------|------------|----------------------------------------------------|
| `base_url`     | `str`      | as for `service(gitlab)`                           |
| `project`      | `str`      | **required**: a numeric id or a path-with-namespace |
| `token`        | `str`      | personal/project access token; required           |
| `author_me`    | `bool`     | restrict to the bot's own MRs; default `false`     |
| `max_attempts` | `int`      | retries per round; default `1`                     |
| `every`        | `duration` | the gap between two checks for work; default `30s`; a range `2m~3m` jitters |

`source_label` is **not** a key here.

**Cadence.** The plugin checks the forge for the project's open merge requests, optionally
narrowed to the bot's own via `author_me`, the moment the service starts, then `every` after
each check that claimed nothing or whose round failed; a round run to a finish is followed
by the next check at once. Concurrency, retries, and the slots behave as for
`service(gitlab)`.

**When an MR fires.** Feedback is read from the MR's **notes** — GitLab has no separate
review list. An MR is eligible when it carries **a note newer than the bot's last word**:
the newest of the bot's own notes, by when it was last edited, is the watermark, and any
other author's note touched after it is new feedback. An MR the bot has never spoken on
counts all of its notes as new. Claim markers never count, the bot's own or a rival's. It
is the agent's reply, posted through the skill, that answers a round; until it does, the
same feedback fires the MR again on a later poll. A `gitlab.mr_comment(mr, …)` in `on_done`
or `on_fail` is the bot speaking too, so it answers the round as well. The loop ends when a
human merges or closes the MR, which drops it from the open set — so there is no
`gitlab.mr_close(mr)` to call in `on_done`.

**The claim.** The same `[afkd-claim]` marker as `service(gitlab)`, kept alive while the
run is and taken off the thread when it ends. The plugin adds `afkd::claimed` when it wins
an MR, but here it is only **status**: the watermark, not the label, decides whether an MR
is claimed again, so the label stays on the MR between rounds and nothing needs to remove
it. There is no park and no clarification gate: a round either finishes (`on_done`) or
fails (`on_fail`).

**The brief.** A run's `task/README.md` names the MR and carries the new feedback, oldest first,
each note attributed to its author:

```markdown
Address review feedback on MR !7.

## New feedback

**陳大文:** the backoff never caps — see `retry.rs`

**carol:** and the jitter is still zero
```

The comment watch works as for `service(gitlab)`: afkd asks the plugin for the MR's notes
while a round runs. The notes the brief was built from are never delivered again.

**Files on the merge request.** The files the MR's description and its notes link are
downloaded when the claim is won, exactly as for [an issue](#servicegitlab-issues): into
the run's `task/` folder, byte for byte, and deleted when the unit finishes or is released;
the token goes only to the API and never on a redirect; a file that cannot be downloaded is
not fatal, and keeps its GitLab path and a line in the service log. The bare MR number is
`task/mr/number`, beside the downloads, which a link named `mr` or `issue` never takes. The
brief carries only the new feedback, so `task/README.md` links, by relative path, the files
that feedback links, and lists in a closing section the files only the description or an
older note links.

```conf
import "afkd"
import "@afkd/gitlab"

reviews :: service(gitlab.mr) {
  base_url  "https://gitlab.example.com"
  project   "group/widgets"
  token     "REPLACE_ME"
  author_me true

  on_claim proc(mr: gitlab.Merge_Request) {
    _ = gitlab.mr_assign_me(mr)
    _ = gitlab.mr_add_label(mr, "afkd::reviewing")
  }
  on_done proc(run: afkd.Run, mr: gitlab.Merge_Request, outcome: afkd.Outcome) { _ = gitlab.mr_remove_label(mr, "afkd::reviewing") }
  on_fail proc(run: afkd.Run, mr: gitlab.Merge_Request, outcome: afkd.Outcome) {
    _ = gitlab.mr_remove_label(mr, "afkd::reviewing")
    _ = gitlab.mr_unassign(mr)
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run: afkd.Run, mr: gitlab.Merge_Request) {
    $ cat $AFKD_SCRATCH_DIR/task/README.md
  }
}
```

## Slots, handles and actions

Both kinds' slots are code ([reference §10.3](https://afkd.sh/docs/reference/#103-slots)), each passed
the run (all but `on_claim`, which runs before one exists), the claimed item, and after the
run its outcome — by position, and a slot writes every one of them, in order, each with its
type:
`on_claim proc(issue: gitlab.Issue)` on `service(gitlab)`, and
`on_done proc(run: afkd.Run, mr: gitlab.Merge_Request, outcome: afkd.Outcome)` on `service(gitlab.mr)`.
Neither kind parks, so neither has `on_park`:

| Slot       | Passed             | Runs                                                       |
|------------|--------------------|------------------------------------------------------------|
| `on_run`   | run, item          | the run itself                                             |
| `on_claim` | item                | once the issue or merge request is claimed, before the run |
| `on_done`  | run, item, outcome | after a run that finished                                  |
| `on_fail`  | run, item, outcome | after a run that failed                                    |

`run` is an `afkd.Run` (`id`, `scratch_dir`) and `outcome` an `afkd.Outcome` (`duration`,
`error`). The item is the plugin's handle for it — a **`gitlab.Issue`** on
`service(gitlab)`, written `issue` in the examples here, and a **`gitlab.Merge_Request`** on
`service(gitlab.mr)`, written `mr`:

| Field    | Type           | `gitlab.Issue` | `gitlab.Merge_Request` | What it is                  |
|----------|----------------|:--------------:|:----------------------:|-----------------------------|
| `id`     | `str`          | ✓              | ✓                      | the `iid`, `"7"`            |
| `key`    | `str`          | ✓              | ✓                      | afkd's claim key for it     |
| `title`  | `str`          | ✓              | ✓                      | its title                   |
| `url`    | `str`          | ✓              | ✓                      | its page on GitLab          |
| `number` | `int`          | ✓              | ✓                      | its `iid`, the number the project shows (`#7`, `!7`), not GitLab's global `id` |
| `labels` | `list[str]`    | ✓              |                        | the names of its labels     |
| `branch` | `str`          |                | ✓                      | the merge request's source branch |

A config passes an item around and compares it, but never builds one. The plugin sends every
field with the claim, as the claiming poll read the item, and they hold for the whole run:
`labels` shows the issue's labels before the claim's own changes, so never the
`afkd::claimed` the claim adds.

afkd runs a slot's statements in the order they are written, and each action it calls is
one request to the plugin, which does it on the item the action is passed first. GitLab's
assignee write replaces the whole set, so `assign_me` and `unassign` read it first and
write it back changed by one row — neither touches an assignment afkd did not make. A
config's types have no subtyping, so each kind has its own six: `service(gitlab)`'s take a
`gitlab.Issue`, and `service(gitlab.mr)`'s — the same six, named with an `mr_` in front — a
`gitlab.Merge_Request`:

| Action (`service(gitlab)`)             | Action (`service(gitlab.mr)`)          | Effect                                  |
|----------------------------------------|----------------------------------------|-----------------------------------------|
| `gitlab.assign_me(issue)`              | `gitlab.mr_assign_me(mr)`              | add the bot to the assignees (`assignee_ids`, unioned in) |
| `gitlab.unassign(issue)`               | `gitlab.mr_unassign(mr)`               | remove **only** the bot from the assignees (a human's stays) |
| `gitlab.add_label(issue, "<name>")`    | `gitlab.mr_add_label(mr, "<name>")`    | add a named label (`add_labels`)        |
| `gitlab.remove_label(issue, "<name>")` | `gitlab.mr_remove_label(mr, "<name>")` | remove a named label (`remove_labels`, by name) |
| `gitlab.close(issue)`                  | `gitlab.mr_close(mr)`                  | close the issue or merge request (`state_event=close`) |
| `gitlab.comment(issue, "<text>")`      | `gitlab.mr_comment(mr, "<text>")`      | post a note, verbatim; in a post-run slot, `#{outcome.duration}` interpolates how long the run took |

Passing the other kind's item — `gitlab.comment(mr, "…")` in a `service(gitlab.mr)` — or
none at all is refused when the config loads.

A plugin exposes no values, so a slot that names the bot in a note or a label writes its
username as a constant of the config's own, `BOT :: "autocoder"`, or reads it with
`env.get("GITLAB_BOT")`. `gitlab.assign_me(issue)` assigns the token's own username without
naming it.

Each action returns a result, like any call: one the forge refused — another 4xx, a token
without the scope — fails with the plugin's sentence. A failing `on_claim` gives the issue
back and fails the run; a failing post-run slot is logged and changes nothing. afkd never
retries a slot's action; the plugin retries what GitLab could not take.

**When GitLab cannot be reached.** An action GitLab could not be reached for, or answered
with a 429 or a 5xx, is queued and the call answers ok, so the slot's next action still runs
and is queued behind it. The plugin retries the queue in the background, each issue's or
merge request's writes in the order they were asked for: the first retry 5 seconds after
the failure, the gap doubling to 5 minutes, for up to an hour. The plugin's own run-end
write — the claim marker's release — is retried the same way, ahead of the post-run slot's
actions. Every write queued is one line in the service log; one given up is a loud line
naming the issue or merge request and what was lost. The queue is held in memory, so a
plugin afkd ends names each write it still owes.

## Where it differs from the built-in

The plugin speaks afkd's plugin wire rather than living inside afkd, and the wire shapes a
few things. Each is deliberate, and none changes what a config means.

- **afkd runs the slots.** The built-in ran its lifecycle blocks itself, inside its own
  claim and finish. Here a slot is code afkd runs in the order it is written, and each
  action is one request to the plugin naming the item it acts on, sent once the plugin's
  own claim or finish has landed: `on_claim` after the claim is won, and the post-run slot
  after the claim marker is released. afkd retries no slot's action, so a post-run
  `gitlab.remove_label(issue, "afkd::claimed")` that GitLab refuses, or that it could not
  be reached for within the hour the plugin retries it, leaves the re-pick gate on the
  issue for a human.
- **Some settings are refused when the service starts, not at `afkd validate`.** afkd types
  the settings against the plugin's manifest before the plugin ever runs. What it cannot
  see — an empty `project` — the plugin refuses when it is greeted, in the built-in's own
  words, and the service ends there.
- **The identity is looked up by whichever call needs it first.** A release unassigns the
  bot by its user id, and afkd may ask for a release before it ever polls — after a
  restart, for a claim a crashed run left. If GitLab would not say who the token belongs to
  at `hello`, the release asks again; if it still cannot, the plugin writes nothing and
  afkd keeps the claim to ask again, as the built-in's reaper waits for the identity.
- **No stop mid-claim.** The built-in abandons a claim a shutdown lands in the middle of;
  the plugin cannot see afkd stop, so it finishes the claim, and afkd hands the unit
  straight back with a release. The issue or merge request ends where the built-in leaves
  it.
- **One reply is at most 64 KiB.** A brief longer than that is handed over whole as
  `task/README.md`, from a file the plugin writes into its own task-files folder — on a
  merge request's brief too. It is cut only when afkd sends no `state_dir` or the file
  cannot be written, and then with a note at the end that says what was cut and that the
  rest is not in the task folder; the note names no skill. A thread with
  more new notes than fit in one reply delivers the newest, and names the ones left out.
- **One poll scans for at most 20 seconds.** afkd gives a plugin 60 seconds to answer a
  poll, and each claim attempt waits three seconds for a rival's marker to show, so a scan
  that keeps losing races stops after seven and leaves the rest of the issues or merge
  requests for the next poll. And every call the plugin answers comes back within 45
  seconds: a forge too slow to answer in that time is treated as if it were down.
- **afkd frames the brief as a plugin's.** A run's `task/README.md` opens `# Work item from plugin
  unit group/widgets#7`, a review round's too, where the built-in's named the vendor and
  the kind in place of `plugin unit` — and a note delivered mid-run calls the issue or
  merge request "this work item" rather than "this issue" or "this merge request".
