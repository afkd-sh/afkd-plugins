# Recorded wire captures and run corpora

Every `.jsonl` here is what a real afkd daemon wrote to its control socket, line for line,
the three `runs*/` trees are `cp -r` copies of a real daemon's `<state dir>/runs`, and
`blockwait-trace.txt` is what `afkd trace` 0.2.489 printed for one of them (the rail tree; afkd
no longer prints it, and no drift gate compares it against afkd). Nothing is hand-written:
the suites derive their expectations from these files, so a re-capture cannot quietly make an
assertion vacuous, and a frame shape this fold has never actually seen — or a run-dir layout
the daemon has never actually written — cannot sneak into the suite as a guess.

Four edits were made to them since, each following a change in afkd that moved nothing else.
afkd 0.2.171 renamed four event tags, so `fire_started`, `fire_ok`, `fire_failed` and
`service_next_fire` were rewritten in place to `run_started`, `run_ok`, `run_failed` and
`service_next_run` — the exact quoted tag, never a bare `fire`, so no service name or log line
moved. And afkd 0.2.173 joins a namespaced name's run-dir segments with `.` rather than `__`, so
the one service dir in each `runs*/` tree was moved from `ops__監視` to `ops.監視`, its contents
untouched. And afkd's v2 config spells a service `package.name`, a package being one flat
group ([reference §12.7](https://afkd.sh/docs/reference/#127-qualified-identity) for
`package.name`, [§12.1](https://afkd.sh/docs/reference/#121-packages) for a package being one
flat group), so the v1 identities were rewritten in place: `ops::nightly`,
`ops::broken`, `ops::sleeper`, `tree::retried` and `ops::監視` to `ops.nightly`, `ops.broken`,
`ops.sleeper`, `tree.retried` and `ops.監視`, and the two-level `ops::db::vacuum` (group
`ops::db`) to `ops.vacuum` (group `ops`). Only exact JSON string values that equal an identity
or a group moved; the log lines, which carry the tag the daemon printed (`[ops::nightly]`), and
the run logs under `runs*/` were left as recorded. And a service has no icon setting in afkd,
whose rows always open on their state mark, so the daemon sends no `icon` key: every `"icon"`
member of a service entry — a snapshot's, a `reloaded` verdict's `added` and `changed`, a
`spawned` service — was deleted from all fourteen captures, 78 in all, and each edited line
parses to its recorded self with that key gone.

They ride into every operator's plugin directory on `afk install`, so they stay small —
about 100 KB for all of them.

## How they were recorded

Against a **throwaway** daemon, never the host's live one: `afkd 0.2.123` (debug), an
isolated `HOME` under `/tmp`, `AFKD_HOME` / `XDG_CONFIG_HOME` / `XDG_STATE_HOME` all
cleared (the daemon honours all three, ADR-0075), and a config written from scratch with
**no provider trigger of any kind** — a hand-run daemon on a real config claims real work
items. Every cadence is `every 1h`, so nothing fires on its own and every fire in these
files was asked for by name over the socket.

```console
$ HOME=/tmp/afkd-fixture PATH=/tmp/afkd-fixture/bin:$PATH \
    setsid target/debug/afkd /tmp/afkd-fixture/afkd.conf
```

A ~200-line python recorder opens a second connection to `<state dir>/sock`, sends
`{"afkd":"hello","proto":1}`, and appends every line it reads. Commands are sent on the
same wire as `{"type":"command","command":"fire","service":"…"}` frames (a tag afkd spells
`run` from 0.2.170 on). Each file ends with the recorder still attached while the daemon takes
its `SIGINT`, so the drain's `meta.quitting` is really in the recording rather than assumed.

A stub `claude` on `PATH` prints one success envelope with `num_turns`, `total_cost_usd`
and a `usage` block, so `agent_finished` carries confirmed turns, cost and tokens.

### The config's shape, and why

Ten services, each there for something an assertion needs: a bare one with a `description`;
four in the `ops` group — `ops.nightly`, `ops.sleeper`, `ops.broken` and
`ops.vacuum`, some of them the ones named below — so a header has members to fold and roll up;
three on one
`heavy :: queue { capacity 2 }` lane at `high` / `normal` / `low`; one carrying a
whole-service `sandbox`, so its snapshot entry is `confined`; one whose `init` faults, so
the board has a `crashed` service and a repeated crash alarm; two long `sleep` fires, so
the lane can be filled and a third fire parks `queued`; a service that prints an
adversarial line set; one that exits non-zero; one nested workflow
(`in_parallel` → `times` → `if`); and one removed by the reload.

## The fourteen captures

| File | What was driven |
|---|---|
| `snapshot.jsonl` | Attach only, onto a board already holding `armed`, `busy`, `queued`, `stopped` and `crashed` services, two groups, a filled lane and services with distinct activity ages. The recorder attaches **after** the setup, so the whole board arrives in one `meta.snapshot`. |
| `fire.jsonl` | One workflow service's whole fire — `run_started` → `step_entered` → `agent_finished` → `run_ok` — with its logs and trace interleaved as the daemon emitted them, then the lane filled and the same service asked to fire again, which is the `service_queued` edge. |
| `trace-burst.jsonl` | A nested workflow, so the tree has depth (root → `in_parallel` → two leaves), sibling ordering, a `guard`, and a `times` loop that **relabels** its node twice. |
| `noise.jsonl` | The supervisor vocabulary and the adversarial log set: a fire that prints SGR, an OSC residue, an embedded `\r`, tabs, `U+202E`, CJK, an emoji and a zero-width space; a fire that fails; a stop/start round trip (`service_stopping` → `service_paused{true}` → `service_paused{false}` → `service_armed`); a re-arm whose `init` faults again (`service_crashed`, twice, which is the daemon's repeat alarm); and a **mid-fire** stop, whose `service_stopping` and settling `service_paused{true}` bracket the drained fire's own `run_ok`. |
| `deep-fail.jsonl` | A nested workflow that **fails below its root**, which none of the five above do: a `guard` whose predicate came back false, closing `skipped` over an `else` body whose `run_cmd` failed; an agent (`mender`) that closed `ok` over a tool call the transcript marked `is_error`; and an agent (`scribe`) whose two tool calls both passed. Those are the tree pane's three non-obvious rules — the worst-hidden-status rollup, the recovered `↻` marker, and the per-kind `agent` collapse default with its failing-subtree escape hatch — and a golden that never sees them pins nothing. |
| `loud-fail.jsonl` | One service whose `run_cmd` prints eight lines and **exits 3**, so a `cmd` leaf closes `failed` with its own output attributed to it. That pairing exists nowhere else in the corpus: `noise.jsonl`'s failing fire and `deep-fail.jsonl`'s failing leaves all close with **zero** node-tagged ring lines, which renders `with_bodies`' auto-expand arm — a failed leaf showing its output unasked — true and invisible. Its stderr line also lands *third* in the ring though the shell printed it last, which is the real interleaving of two pipes and the reason the body is asserted in ring order. |
| `backfill.jsonl` | One fire with the recorder attached **mid-fire**, so its `meta.snapshot` carries the service `busy` and the live frames are the second half of a run whose first half is already on disk. Recorded beside the two run corpora below, in the fourth session. |
| `reload.jsonl` | A real reconcile: a running service removed (`orphaned`, then a `meta.dropped` when it stops), one whose display metadata drifted (`changed`), one whose recipe drifted while running (`stale`), one added (`added`), and the post-reload `order`. |
| `packages.jsonl` | A v2 board of two packages and `main`: `claude.brownout` alone in `claude`, the `selfdev.develop` family (`instances 2`) and `selfdev.discuss` in `selfdev`, and a bare `janitor`; one copy of the family run by name, so its row goes busy. The board a grouped view spells member leaves on. |
| `lane.jsonl` | One lane's capacity moved over the wire: `ops.heavy` at its declared 2, holding a two-copy family and a single service, asked for 3, 0 (the pause), 40 (answered 32, the daemon's clamp) and an unknown lane (answered by `meta.error`), then put back to 2 by a reload of the unchanged config. |
| `blocks.jsonl` | A `with queue(…)` block waiting on a lane: attached while `blocker`'s block waits on `heavy` behind `holder`'s run, so the snapshot's `lanes` table lists `gpu`, a lane no service names, and counts the block's wait on `heavy`; then the release, a `meta.lanes` that frees both lanes, and `gpu` widened to 2. |
| `block-wait.jsonl` | A `with queue(…)` block's whole wait: attached **before** either run, so the live wire carries `blocker`'s `run_started`, its `queue_wait` node and its `run_queue_waiting` while `holder`'s run holds `heavy`, then holder's `run_ok`, the block's `run_queue_entered`, its `queue` nodes on `heavy` and `gpu`, and blocker's `run_ok`. |
| `family.jsonl` | Multi-copy services: an `instances 3` service with two of its copies run by name, so their logs and trees interleave and their trace ids collide, beside a single service in the same package; and an `instances auto` pool whose run mints a copy (`meta.spawned`), which is then stopped by name and retired (`meta.dropped`). |
| `troubled.jsonl` | Attach after three manual runs: `broken` failed its run, `fine` passed one, and `ops.flaky` failed one and was stopped and started again, so the snapshot carries `faulted_since_arm` `true`, `false` and `false` over a failure count. Then `broken` stopped and started on the recorder's wire (`service_stopping` → `service_paused{true}` → `service_paused{false}` → `service_armed`), the re-arm that clears the mark. |

`meta.host_load` rides along in all of them.

## The three run corpora

| Tree | What it holds |
|---|---|
| `runs/` | `<state dir>/runs` copied once the fourth session's last fire had finished: four run dirs across two daemon generations, of which the window walk keeps three. |
| `runs-midfire/` | The same tree copied **during** that fire, so its newest run dir is an in-progress one whose trace still has open nodes and whose `run.log` stops mid-output. |
| `runs-blockwait/` | `<state dir>/runs` copied once the tenth session's run had finished: `blocker`'s one kept run, whose trace holds a `queue_wait` node on `heavy`, a `queue` node on each of `heavy` and `gpu`, and an `http` node for one `GET`. |
| `blockwait-trace.txt` | `afkd trace` 0.2.489's stdout for that run's `trace.jsonl`, the rail tree, from the same build: the rows the run view of the same run, served off disk, is held to. `afkd trace` has printed the narration tree since afkd `6a72e113`, so it cannot re-record this, and the drift gate no longer compares it against afkd. |

None is read in place. Git carries no mtimes, and `recent_run_dirs` orders a service's run
dirs by mtime — so `backfill.test.mjs` copies the tree to a scratch dir and restores each run
dir's mtime from the instant its own name encodes, which is the chronology git *does* carry.

### The second session, and what it did not touch

`deep-fail.jsonl` was recorded in its **own** session against `afkd 0.2.127` (debug), the same
way and under the same rules: a throwaway daemon, an isolated `HOME` under `/tmp`, `AFKD_HOME` /
`XDG_CONFIG_HOME` / `XDG_STATE_HOME` cleared, a config with no provider trigger and an
`every 1h` cadence, and the one service fired by name over the socket. The original five were
**not** re-recorded, so no existing golden moved.

Its config is one service over one workflow — `run_agent scribe`, `run_agent mender`, then an
`if run_cmd "false" { … } else { run_cmd "exit 3" }`. Each construct is there for a shape the
daemon's own code produces: `run_workflow` is the only step that opens a `NodeKind::Workflow`,
so it is what gives the capture a root; `crates/claude/src/stream.rs` opens a `Tool` node per
`tool_use` parented onto the agent's node and closes it `Failed` on an `is_error` result, while
the agent node itself closes off the worker's *success* envelope — which is the one real `↻`
case; and a false guard closes its own node `Skipped` while a faulting `else` body still
propagates, which is a non-failing parent hiding a `✗`.

The stub `claude` is the existing one plus a `stream-json` transcript per invocation, switched on
a counter file so the two calls differ deterministically: the first prints two `tool_result`
blocks with `is_error: false`, the second an `is_error: true` followed by a passing one. Both
print the same terminal `result` envelope, which is why both agent nodes close `ok`.

A guard *predicate* could not have stood in for either failure: `eval_guard` runs its leaves
through the un-bracketed step path and opens no node at all.

### The third session

`loud-fail.jsonl` was recorded the same way again — `afkd 0.2.127` (debug), a throwaway daemon, an
isolated `HOME` under `/tmp`, the three home variables cleared, one service on an `every 1h`
cadence fired by name over the socket — and neither the original five nor `deep-fail.jsonl` was
re-recorded, so again no existing golden moved. No stub `claude` is involved: its config is one
service and one step, `run_cmd` on a shell script that prints seven lines to stdout, one to
stderr, and exits 3. Eight lines is deliberate — `treeview::BODY_ELIDE` is five, so the rendered
body shows five and counts three, which is the elision boundary with a live case on both sides of
it. One line carries CJK, so the body row's own width measuring is exercised rather than assumed.

### The fourth session: the disk backfill

`backfill.jsonl`, `runs/` and `runs-midfire/` were recorded together, in one session, the same
way again — `afkd 0.2.130` (debug), a throwaway daemon, an isolated `HOME` under `/tmp`, the
three home variables cleared, one service on an `every 1h` cadence fired by name over the
socket, no provider trigger. None of the earlier files was re-recorded, so no existing golden
moved.

Its config is one service, `ops::監視` (now `ops.監視`, the name its run dir always had) —
namespaced and wide-glyph on purpose, so the run-dir encoding and a CJK path segment are on the
path of every read — over one workflow:
an `in_parallel` of a loud command and a quiet one, then an `if run_cmd "true" { … }`, then a
third command. The loud one prints the adversarial line set a quarter of a second apart (SGR,
an OSC residue, an embedded `\r`, tabs, `U+202E`, CJK, an emoji, a zero-width space); the
spacing is what makes a mid-fire copy land *inside* the output rather than before or after it.

The session, in order:

1. a daemon starts and the service fires once — that generation's run dir;
2. the daemon takes its `SIGINT` and a **second** daemon starts, which re-mints the trace id
   allocator. That is the generation boundary `tree_backfill_window` stops before, and it is
   really in the corpus rather than asserted over one that cannot show it;
3. the second generation fires twice, so the window is genuinely **multi-dir**;
4. a fourth fire starts, the recorder attaches ~0.8s **into** it — so its `meta.snapshot`
   carries the service `busy` — and `runs-midfire/` is copied ~1.5s later, while the fire is
   still opening nodes and printing;
5. the fire finishes, `runs/` is copied, and the daemon takes its `SIGINT` with the recorder
   still attached.

So `runs-midfire/` and the live half of `backfill.jsonl` are two views of the **same**
in-progress run, overlapping on both the nodes opened in that window and the lines written in
it. That overlap is the only thing that makes `backfill.test.mjs`'s seam assertions mean
anything, and it exists because both came out of one session rather than being arranged.

`runs/` holds four run dirs and the window walk keeps **three**: the fourth is the first
daemon's, whose ids were re-minted under it.

Two things this session could not record, and does not fake:

- **A fire-less lifecycle run dir.** One is persisted only by a service under `in_sandbox`,
  whose `init` opens a lone `sandbox` node and nothing else — and this host's kernel refuses
  `bwrap` a user namespace, so the sandbox never enters. The walk rule that skips such a dir is
  therefore exercised by the Rust's own tests and by nothing here.
- **`service_checking` / `service_check_done`**, for the same reason as every other session
  below.

### The fifth session: multi-copy families

`family.jsonl` was recorded on its own, the same way again, against `afkd 0.2.379` (debug, the
worktree of card Ch4xZeEQ): a throwaway daemon started with `env -i` and an isolated `HOME`
under `/tmp`, so no `AFKD_HOME` / `XDG_*` reached it, a v2 config with no provider trigger and
an `every 1h` cadence everywhere. None of the earlier files was re-recorded, so no existing
golden moved. The recorder is the same shape as before — a second connection to
`<state dir>/sock`, `{"afkd":"hello","proto":1}`, every line appended — so the file opens on
the daemon's `welcome`, as `loud-fail.jsonl` does.

Its config is a `selfdev` package holding `develop` (`instances 3`; a `printf` of a CJK line
and a second line, then `sleep 3`) and `review` (one copy), and in the main package `backup`
(`instances auto`, `sleep 3`), which validates with the expected warning that an
`auto` pool behind an interval adds runs, not capacity. The session, in order:

1. attach, then `run selfdev.develop.0` and, 0.3s later, `run selfdev.develop.1` — two of the
   three copies busy, both numbering their nodes from 1, so the family tree's remap is
   exercised on a real collision;
2. `run backup.0` — the pool's only copy goes busy, and the controller mints `backup.1`
   (`meta.spawned`, the pool-spliced `order` with it);
3. the three runs finish, then `stop backup.1` — the copy is dropped on the retire edge
   (`meta.dropped`);
4. the daemon takes its `SIGINT` with the recorder still attached.

### The sixth session: packages

`packages.jsonl` was recorded on its own, the same way as the fifth, against `afkd 0.2.382`
(debug, the worktree of card OzkBHL3y): a throwaway daemon started with `env -i` and an isolated
`HOME` under `/tmp`, a v2 config with no provider trigger and an `every 1h` cadence everywhere,
and the same recorder, so the file opens on the daemon's `welcome`. None of the earlier files was
re-recorded, so no existing golden moved.

Its config is the dashboard's own example: `daemon.afk` imports `claude` and `selfdev` and
declares `janitor`; `claude/claude.afk` declares `brownout`; and `selfdev/selfdev.afk` declares
`develop` (`instances 2`; a `printf` of a CJK line and a second line, then `sleep 3`) and
`discuss`. The session, in order:

1. attach, then `run selfdev.develop.0` — the family row goes busy, one copy of two;
2. the run finishes;
3. the daemon takes its `SIGINT` with the recorder still attached.

### The seventh session: lane capacity

`lane.jsonl` was recorded on its own, the same way as the fifth, against `afkd 0.2.387` (debug,
the worktree of card rFc4Df2G): a throwaway daemon started with `env -i` and an isolated `HOME`
under `/tmp`, a v2 config with no provider trigger and an `every 1h` cadence everywhere, and the
same recorder, so the file opens on the daemon's `welcome`. None of the earlier files was
re-recorded, so no existing golden moved.

Its config: `daemon.afk` imports `ops` and declares `janitor`; `ops/ops.afk`
declares `heavy :: queue { capacity 2 }`, `nightly` (`queue heavy`, `instances 2`, a wide-glyph
`description`), `vacuum` (`queue heavy`) and `solo` (no queue). The session, in order, every
command sent on the recorder's own wire as `{"type":"command","command":"queue_parallelism",…}`:

1. attach — the snapshot puts all three members of `ops.heavy` at 2;
2. `ops.heavy` 3, 0 and 40 — each answered by a `meta.queue_parallelism` broadcast naming the
   capacity the lane now holds: 3, 0 and **32**, the daemon's clamp rather than the 40 asked;
3. `ops.ghost` 2 — answered to the asker alone with `meta.error` `Queue ops.ghost does not exist`;
4. `reload` with the config unchanged — the daemon puts the declared 2 back, broadcasts it, and
   says so in the reload summary;
5. the daemon takes its `SIGINT` with the recorder still attached.

### The eighth session: a block on a lane

`blocks.jsonl` was recorded on its own, the same way as the fifth, against `afkd 0.2.441`
(release, master at `9b1e1a21`): a throwaway daemon started with `env -i` and an isolated `HOME`
under `/tmp`, so no `AFKD_HOME` / `XDG_*` reached it, its working directory that `HOME` because
the config's marker file is a relative path, and the same recorder, so the file opens on the
daemon's `welcome`. None of the earlier files was re-recorded, so no existing golden moved.

Its config, `daemon.afk`, verbatim except for its slot heads: the recorded file wrote them with
their types, `run: core.Run`, as that afkd needed, and they are written here with their
names alone (reference §10.3):

```afk
import "core"; import "svc:manual"

heavy :: queue
gpu :: queue

holder :: service(manual) {
  queue heavy
  on_run proc(run) {
    $ for _ in $(seq 400); do [ -f release.marker ] && break; sleep 0.05; done
  }
}

blocker :: service(manual) {
  on_run proc(run) {
    $ true
    with queue(heavy) {
      $ true
    }
    with queue(gpu) {
      $ true
    }
  }
}
```

The session, in order:

1. `afk run holder`, and once it is busy, `afk run blocker`, whose `with queue(heavy)` block
   waits behind holder's run (`service blocker: queued (heavy)` in the daemon's log);
2. attach — the snapshot carries `lanes` `gpu` 1/0/0 and `heavy` 1/1/1, holder `busy` on `heavy`,
   and blocker `queued`, on no lane, `waiting_on` `heavy`;
3. 1.5s later, `touch release.marker`: holder's run ends, the block is admitted, then the `gpu`
   block runs, and the next tick's `meta.lanes` reads both lanes free;
4. `gpu` 2, sent on the recorder's own wire as
   `{"type":"command","command":"queue_parallelism",…}` — answered by a
   `meta.queue_parallelism` broadcast and then a `meta.lanes` with `gpu` at 2;
5. the daemon takes its `SIGINT` with the recorder still attached.

### The ninth session: a block that waits

`block-wait.jsonl` was recorded on its own, the same way as the eighth, against `afkd 0.2.464`
(release, master at `93d3b210`): a throwaway daemon started with `env -i` and an isolated `HOME`
under `/tmp`, its working directory that `HOME`, and the same recorder, so the file opens on the
daemon's `welcome`. Its config is the eighth's, verbatim. None of the earlier files was
re-recorded, so no existing golden moved: `blocks.jsonl` attaches mid-wait, so it holds the
snapshot's `waiting_on` and the admission but neither the wait's own event nor its node, and its
tests and the drain golden fold it at fixed cuts.

The session, in order:

1. attach — the snapshot carries both services `armed` and both lanes free;
2. 1s later, `run holder`, and 0.5s after that, `run blocker`: blocker's first `$ true` runs,
   then its `with queue(heavy)` block opens a `queue_wait` node labelled `heavy` and the daemon
   sends `run_queue_waiting` `{service: blocker, queue: heavy}`;
3. 1.5s later, `touch release.marker`: holder's run ends (`run_ok`), the wait's node closes, the
   daemon sends `run_queue_entered`, and the block's `queue` node on `heavy` runs, then the
   `gpu` block's, then blocker's `run_ok`;
4. the daemon takes its `SIGINT` with the recorder still attached.

### The tenth session: a block's wait and a request, kept on disk

`runs-blockwait/` and `blockwait-trace.txt` were recorded on their own, against `afkd 0.2.489`
(release, master at `efc2f23d`): a throwaway daemon started with `env -i` and an isolated `HOME`
under `/tmp`, its working directory that `HOME`, and no recorder, since nothing here is a wire
capture. None of the earlier files was re-recorded.

`blockwait-trace.txt` is the rail tree `afkd trace` 0.2.489 printed. `afkd trace` has printed the
narration tree since afkd `6a72e113` (queue nodes print no line there), so it can no longer
re-record this text, and the drift gate no longer compares it against afkd: it stays as the run
view's pinned expectation in `backfill.test.mjs`. The `afkd trace` step in the recipe below is
a historical record.

Its config is the eighth's with three lines added: `import "core:http"`, `keep_runs always` in
`blocker`, and a last step in `blocker` that `GET`s a 23-byte file off a
`python3 -m http.server` bound to a free loopback port. `keep_runs always` is there because
under the default `keep_runs on_fail` a run that ends `ok` is removed from the temp root with
nothing kept, so there would be no run dir to copy; the request is there so the trace holds an
`http` node and its `N B` OUT cell. `blocker`, verbatim except for its slot head, which the
recorded file wrote with its type, `run: core.Run`, as that afkd needed:

```afk
blocker :: service(manual) {
  keep_runs always
  on_run proc(run) {
    $ true
    with queue(heavy) {
      $ true
    }
    with queue(gpu) {
      $ true
    }
    _ = http.get("http://127.0.0.1:52637/ok.txt")
  }
}
```

The session, in order:

1. `afk run holder`, and once `afk status` shows it busy, `afk run blocker`, whose
   `with queue(heavy)` block waits behind holder's run (`service blocker: queued (heavy)` in the
   daemon's log);
2. 1.5s later, `touch release.marker`: holder's run ends, the block is admitted, then the `gpu`
   block runs, then the request is answered `200` with the file's 23 bytes, and blocker's run
   ends `ok`;
3. the daemon takes its `SIGINT`;
4. `cp -r <state dir>/runs/blocker runs-blockwait/`, then
   `afkd trace runs-blockwait/blocker/<run>/trace.jsonl > blockwait-trace.txt`.

### The eleventh session: a failed run before the attach

`troubled.jsonl` was recorded on its own, against `afkd 0.2.551` (release, master at
`3aabc520`, the first daemon to put `faulted_since_arm` on the snapshot): a throwaway daemon
started with `env -i` and an isolated `HOME` under `/tmp`, so no `AFKD_HOME` / `XDG_*` reached
it, and the same recorder, so the file opens on the daemon's `welcome`. None of the earlier
files was re-recorded, so no existing golden moved.

Its config, `daemon.afk` and `ops/ops.afk`, verbatim except for their slot heads and an import:
the recorded files wrote each head with its type, `run: afkd.Run`, and so an `import "afkd"`
for it, as that afkd needed, and both are written here without:

```afk
import "svc:manual"
import "ops"

fine :: service(manual) {
  on_run proc(run) {
    $ true
  }
}

broken :: service(manual) {
  on_run proc(run) {
    $ echo "デプロイ失敗 — exit 1"; false
  }
}
```

```afk
import "svc:manual"

flaky :: service(manual) {
  on_run proc(run) {
    $ echo "デプロイ失敗 — exit 1"; false
  }
}
```

The session, in order:

1. `afk run fine`, `afk run broken` and `afk run ops.flaky`, and once `afk status` shows
   all three idle, `afk stop ops.flaky` and `afk start ops.flaky`;
2. attach — the snapshot carries `broken` with `faulted_since_arm` `true`, `fine` with `false`
   and no failure, and `ops.flaky` with `false` over `run_failures_total` 1, the re-arm having
   cleared its mark and kept its count;
3. 1s later, `stop broken`, sent on the recorder's own wire, and once its
   `service_paused{true}` arrives, `start broken`, answered by its `service_armed`;
4. the daemon takes its `SIGINT` with the recorder still attached.

## The lane table the earlier captures predate

Every capture before the eighth was recorded before afkd sent a lane table, so their snapshots
carry no `lanes` key, and folded as recorded they draw no `Queues` section, as an older daemon's
board does. `testkit.mjs`'s `STATED_LANES` gives the snapshot of each capture whose config
declares a lane the table afkd's registry held at that attach, and `readCapture` reads it into
the snapshot frame. The eighth and the ninth carry the daemon's own table. The recordings
themselves are untouched: a stated table is a test's statement, not a frame the daemon wrote,
and `readRecording` still reads each file as recorded.

## What is *not* in here, and why nothing hand-writes it

`service_checking` and `service_check_done` are a **poller's** beat, and a poller is a
provider trigger — the one thing this capture refuses to configure. `service_error` is a
swallowed trigger diagnostic from the same place. Neither is hand-written into a fixture:
those arms are exercised by the whole-corpus no-throw replay and by nothing else, and no
acceptance criterion names them. A fabricated frame would be a guess about the wire wearing
a recording's clothes.
