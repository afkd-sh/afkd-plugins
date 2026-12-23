# afkd plugins

The plugins afkd provides. One directory per plugin, named for the plugin
itself, holding that plugin's own `afkd-plugin.toml` at its root.

- [`@afkd/web_top`](@afkd/web_top) — a companion that relays `afkd top`'s
  control wire to a browser.
- [`@afkd/gitea`](@afkd/gitea) — Gitea issues and pull-request reviews as afkd
  triggers, with the skill an agent answers them through.
- [`@afkd/trello`](@afkd/trello) — Trello cards as afkd triggers, the reads and writes a
  config makes through a `trello.Account`, and the skill an agent works the card through.
- [`@afkd/gitlab`](@afkd/gitlab) — GitLab issues and merge-request reviews as afkd
  triggers, with the skill an agent answers them through.
- [`@afkd/github`](@afkd/github) — GitHub issues and pull-request reviews as afkd
  triggers, with the skill an agent answers them through.
- [`@afkd/linear`](@afkd/linear) — Linear issues as afkd triggers, the reads and writes a
  config makes through a `linear.Workspace`, and the skill an agent works the issue through.
- [`@afkd/jira`](@afkd/jira) — Jira Cloud issues as afkd triggers, and the comment, move and
  attach calls a config makes on them through a `jira.Site`.
- [`@afkd/telegram`](@afkd/telegram) — every kind of Bot API 10.5 `Update` a Telegram bot
  receives (a message, a callback query, a reaction, a poll answer, an inline query and the
  rest) as an afkd trigger, every Bot API type as a struct of Telegram's own name, the whole
  Bot API, all 194 methods, a config calls as actions through a `telegram.Bot` (`send_message`,
  `send_document`, `set_message_reaction`, `edit_message_text`, `answer_callback_query`,
  `delete_message`, `send_rich_message`, `send_game` and the rest), and the skill an
  agent does the same through.
- [`@afkd_cloud/board`](@afkd_cloud/board) — the cards of a board on app.afkd.sh as afkd
  triggers, claimed one per run by the `afkd/claimed` label, the reads and writes a config
  makes through an `afkd_board.Board`, and the skill an agent works the card through.

Each plugin carries its own README, its own `node --test` suite and its own
fixtures. A script a plugin is built with but does not ship lives under
`tools/` at the plugin's own path. A plugin that has to be held to a real afkd
also has a drift gate, under `drift/` at the plugin's own path. Every gate is a
member of the Cargo workspace at the root, beside `checks/`, which holds the
whole tree to the rules every plugin shares, so one command runs them all:

```console
$ AFKD_SRC=/path/to/afkd AFKD_SITE_SRC=/path/to/afkd.sh cargo test
```

A gate runs the `afk` and the `afkd` first on `PATH`, the installed ones, and
never builds afkd: every command goes through `afk`, and only the daemon runs
from `afkd`. `AFKD_SRC` names an afkd checkout for the tests that read afkd's own
source, in a gate and in a plugin's own suites alike, and `AFKD_SITE_SRC` an
afkd-sh/afkd.sh checkout for the one that reads the plugin index the site
serves; without one those tests skip and say so. That is how `.github/workflows/release.yml` runs a plugin's
suites on every push, and a red suite does not publish.

## Installing

Plugins here are published as per-plugin release tarballs and listed in afkd's
plugin index, so a name is enough. A release is finished and holds only what the
plugin runs, and each archive also carries the two licence texts, `LICENSE-MIT`
and `LICENSE-APACHE`: the eight compiled plugins publish one archive per platform
(x86_64 and aarch64 Linux, a static binary each) beside their manifest and any
skill, and web_top the relay, the page and its modules. afkd never builds a
plugin, so no operator's host needs a toolchain. `tools/pack-release` is the one
list of what each release ships.

```
afk install @afkd/web_top
```

`afk update @afkd/web_top` picks up the next release, provided it raises the
`version` in the plugin's `afkd-plugin.toml`: afkd decides that an install is
already current on the version alone. Each plugin's release tag is fixed and
moves onto the newest release, because `afk update` re-fetches the source URL
it recorded at install time.

## License

Licensed under either of

- Apache License, Version 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE))
- MIT license ([`LICENSE-MIT`](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this repository by you, as defined in the Apache-2.0 license,
shall be dual-licensed as above, without any additional terms or conditions.
