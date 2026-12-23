# `@afkd/jira`

A **provider** plugin with one trigger kind, [`service(jira)`](#servicejira-issues): it claims
Jira Cloud issues one per run, from the statuses it watches in the projects it names, and
hands every slot the [`jira.Site`](#jirasite) its credential settings build beside the issue.
Through that site a slot [comments on the issue, moves it and attaches a file to
it](#the-actions).

It ships no skill: the agent reads the issue from its brief, and what happens in Jira is what
the config's slots do. It reaches Jira Cloud only, not Jira Data Center, with an account's
email address and [an API token](#the-token). See
[`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks, and
[the afk language](https://afkd.sh/docs/reference/) for the configs that use it.

It is a Rust program, released as a finished binary.

## Install it

```console
$ afk install @afkd/jira
```

afkd downloads the release built for this host's platform — `x86_64-linux` or
`aarch64-linux`, a static binary that runs on any Linux of that CPU — and places it as it
is: the manifest, the `afkd-jira` binary and the `LICENSE-MIT` and `LICENSE-APACHE` texts,
nothing else. Nothing is compiled on your host, and no Rust toolchain is needed there.
Installing it needs **afkd 0.2.714 or newer**, the first whose unit brief is the folder
`task/`, where this plugin's `task/README.md` is framed; `afk update @afkd/jira` moves an
installed copy onto the next release.

From a checkout of this repository, build and pack it the way the release does, then name
the packed directory:

```console
$ cargo build --release --locked --manifest-path @afkd/jira/Cargo.toml
$ tools/pack-release jira /tmp/afkd-release @afkd/jira/target/release/afkd-jira
$ afk install /tmp/afkd-release/afkd-jira
```

The config below is written in the afk language of **afkd 0.2.875 or newer**, which lets a
slot head leave its parameters' types to its kind, `on_done proc(run, site, issue, outcome)`;
an older afkd still runs the plugin, but refuses the example when it loads.

A config file uses the plugin by importing it, and then names it by its leaf, `jira`:

```conf
import "std:duration"
import "std:env"
import "@afkd/jira"

task :: proc() {
  $ cat $AFKD_SCRATCH_DIR/task/README.md
  $ echo "what was done" > $AFKD_SCRATCH_DIR/report.md
}

develop :: service(jira) {
  url          "https://acme.atlassian.net"
  email        "afkd@acme.example"
  token        env.get("JIRA_API_TOKEN") ?? fail("JIRA_API_TOKEN is unset")
  project      "OPS"
  claim_from   "To Do"
  max_attempts 2
  every        1m~3m

  on_claim proc(site, issue) {
    match jira.move_issue(site, issue, "In Progress") {
      Ok() => { }
      Err(e) => fail("jira.move_issue: #{e.message}")
    }
  }
  on_done proc(run, site, issue, outcome) {
    match jira.create_attachment(site, issue, "#{run.scratch_dir}/report.md") {
      Ok() => { }
      Err(e) => fail("jira.create_attachment: #{e.message}")
    }
    match jira.create_comment(site, issue, "afkd finished this issue in #{duration.to_str(outcome.duration)}.") {
      Ok() => { }
      Err(e) => fail("jira.create_comment: #{e.message}")
    }
    match jira.move_issue(site, issue, "Done") {
      Ok() => { }
      Err(e) => fail("jira.move_issue: #{e.message}")
    }
  }
  on_fail proc(run, site, issue, outcome) {
    match jira.create_comment(site, issue, "afkd could not finish this issue.") {
      Ok() => { }
      Err(e) => fail("jira.create_comment: #{e.message}")
    }
    match jira.move_issue(site, issue, "In Review") {
      Ok() => { }
      Err(e) => fail("jira.move_issue: #{e.message}")
    }
  }

  work_dir "/srv/acme/widgets"
  on_run proc(run, site, issue) { task() }
}
```

The token comes from the daemon's environment, so it never sits in the file. The statuses
are your workflow's own: write the names your projects use.

## `service(jira)` (issues)

| Setting      | Type        | Is                                                             |
|--------------|-------------|----------------------------------------------------------------|
| `url`        | `str`       | the site, [as the token needs it](#the-token)                   |
| `email`      | `str`       | the email address of the account the token is for              |
| `token`      | `str`       | an API token of that account                                   |
| `project`    | `list[str]` | the keys of the projects issues are claimed from               |
| `claim_from` | `list[str]` | the statuses new issues are claimed from, by name              |

All five are required. `max_attempts` and `every` are afkd's own, read by afkd for every kind
that claims its work.

Project and status are the only filters. With Jira Software, issues are taken in rank order,
the order of the backlog; on a site without it, oldest first.

**A claim** is a comment, `[afkd-claim] owner=…`, which the plugin posts on the issue, waits
3 seconds over and reads back, so that two afkd instances agree on one owner. afkd renews it
while the run goes on, and the plugin deletes it when the run is over. A claim whose run died
and was never released keeps others out for an hour.

**A slot must move the issue** out of its `claim_from` statuses, on success and on failure:
an issue still there when its run is over is claimed again on a later poll. The plugin moves no
issue on its own, so one whose run died after a slot moved it, as `on_claim` does above, stays
where it was moved: move it back to have it claimed again.

**The brief**, `task/README.md` in the run's scratch directory, holds the title, the
description, the comments and the names of the attachments. Attachments are not downloaded.
Comments added while the run goes on reach it as they arrive. Comments written by the token's
own account are taken for afkd's and left out of both, so **give afkd an account of its
own**.

afkd reads at most 64 KiB in one line from a plugin. A brief too long for that is written
whole to a file under the plugin's own state directory, which afkd copies to
`task/README.md`, and the file is deleted when the run is over. Only if it cannot be written
is the brief cut, losing its newest comments first, and the log says why. The handle's
`description` is cut to fit the line, and says so where it is.

The run carries no environment variable of the plugin's: the token stays with the plugin.

### The slots

| Slot       | Is passed                     | Runs                                    |
|------------|-------------------------------|-----------------------------------------|
| `on_run`   | `run, site, issue`            | for a claimed issue, and does the work  |
| `on_claim` | `site, issue`                 | once it is claimed, before the run      |
| `on_done`  | `run, site, issue, outcome`   | after the run finished the issue        |
| `on_fail`  | `run, site, issue, outcome`   | after every attempt at it failed        |

`run` is an `afkd.Run` and `outcome` an `afkd.Outcome`.

### `jira.Site`

The struct the three connection settings build, with the fields `url`, `email` and `token`, a
secret. It reaches every project the account may see.

### `jira.Issue`

| Field         | Type        | Is                                               |
|---------------|-------------|--------------------------------------------------|
| `id`          | `str`       | its key, `OPS-7`                                 |
| `project`     | `str`       | the key of its project                           |
| `title`       | `str`       | its summary                                      |
| `url`         | `str`       | the address a person opens it at                 |
| `description` | `str`       | its description as text, empty when it has none  |
| `status`      | `str`       | the status it was claimed in                     |
| `type`        | `str`       | its issue type                                   |
| `labels`      | `list[str]` | its labels                                       |
| `priority`    | `str?`      | its priority                                     |
| `assignee`    | `str?`      | its assignee's display name                      |
| `parent`      | `str?`      | the key of its parent issue                      |

## The actions

Each takes the site and the issue its slot is passed, and answers a `Result` whose `Err` says
what Jira or the plugin refused. A site whose `url` is not the one the issue was claimed
through is refused.

| Action                                      | Does                                            |
|---------------------------------------------|-------------------------------------------------|
| `jira.create_comment(site, issue, body)`    | posts a comment; fenced code stays code, all else is plain text |
| `jira.move_issue(site, issue, status)`      | takes the issue through a transition that leads to `status` |
| `jira.create_attachment(site, issue, file)` | attaches the file at the absolute path `file`, up to 100 MiB |

`move_issue` moves only where the workflow has a transition from the issue's status, and says
which statuses it can reach otherwise. An issue already in `status` is left as it is. A
transition whose screen requires a field is refused by Jira, and that refusal is the error.

## The token

Make one in your Atlassian account, under **Security → API tokens**. Which `url` to write
depends on whether it has scopes.

**Without scopes**, the token may do all its account may, and `url` is the site's own:
`https://<site>.atlassian.net`.

**With scopes**, `url` is Atlassian's gateway to the site,
`https://api.atlassian.com/ex/jira/<cloudId>`. Your site answers its `cloudId` at
`https://<site>.atlassian.net/_edge/tenant_info`. The calls the plugin makes need these
scopes:

| Scope             | For                                                                  |
|-------------------|----------------------------------------------------------------------|
| `read:jira-user`  | reading which account the token is for                               |
| `read:jira-work`  | searching and reading issues, comments, fields and transitions       |
| `write:jira-work` | writing, editing and deleting comments, moving issues and attaching  |

**Jira permissions.** In each project the account needs to browse the project, add comments,
edit and delete its own comments, transition issues and create attachments.
