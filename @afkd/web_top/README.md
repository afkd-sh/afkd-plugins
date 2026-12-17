# `@afkd/web_top`

A **companion** plugin: a program the daemon runs alongside itself for as long as it runs.
This one is a **relay** — `afkd top`'s wire, put in front of a browser. Every subscriber
gets its own attach to the control socket, every frame that attach reads is forwarded
verbatim as one server-sent event, and the operator's intents come back the other way as
`command` frames on that same attach. The one thing it does on its own account is the
[disk backfill](#the-disk-backfill): the run history the local socket never serves.

It is python3, standard library only, one file, no build step and no toolchain on the host.
See [`docs/plugins.md`](https://afkd.sh/docs/plugins/) for the wire it speaks.

## It is not authenticated. Read this first.

The relay puts an **unauthenticated** control channel on a TCP port: anyone who can reach
that port can start, stop, restart and run every service the daemon runs, with the
daemon's own privileges. There is no password, no token and no session.

That is why `listen` defaults to `127.0.0.1`, where the trust boundary is the machine. The
setting exists because an operator with a private network and a reason may widen it, and a
`listen` that refused anything but loopback would be a setting that lies — but widening it is
a decision, not a default. Put a reverse proxy that authenticates in front of it, or leave
it on loopback and reach it through an SSH tunnel.

## Install it, then configure it

```console
$ afk install @afkd/web_top
Installed @afkd/web_top 0.15.2 (companion)
  name it in a `plugin` block and the daemon will run it
```

Under a v2 config — a `daemon.afk` — installing is what runs it: no config line names a
companion. What lands in `plugins/@afkd/web_top/` is what the relay serves and runs — the
manifest, `web_top`, the page, its stylesheet and the modules it loads — and none of the
suites, fixtures or goldens below. Its settings live beside its install directory, in
`plugins/@afkd/web_top.afk`:

```text
// ~/.config/afkd/plugins/@afkd/web_top.afk
listen "127.0.0.1:8771"
```

With no file it runs on the defaults below. Under a v1 `afkd.conf`, the same keys go in a
`plugin @afkd/web_top { … }` block, and that block is what starts it.

The daemon spawns it, hands it the socket it just bound, and pumps its output into the
daemon log under its own tag:

```text
companion @afkd/web_top: started (pid=5467)
companion @afkd/web_top: out (serving http://127.0.0.1:8771)
```

An empty file or block is legal and comes up on the defaults; a key the manifest does not
declare, or a value of the wrong type, fails `afk validate` rather than being quietly
ignored. A changed file restarts the relay on the next reload, with the new settings.

## Settings

| Key | Type | Default | What it does |
|---|---|---|---|
| `listen` | str | `"127.0.0.1:8771"` | the IPv4 address to serve on, as `"host[:port]"` — the shape afkd's own `bind { listen … }` takes. A bare host keeps port `8771`, and `:0` binds an ephemeral port and prints the one it got. Read the section above before you widen the host |
| `max_clients` | int | `8` | how many subscribers may be attached at once; the next one is a `503` |
| `runs_dir` | str | `<state dir>/runs` | where the daemon **keeps** its runs. Read off disk on every subscriber's attach and served ahead of that subscriber's live frames, so a run view opened after a fire is not empty — see *The disk backfill*. Set it when afkd's own top-level `runs_dir` moves the corpus off the default. A run in flight under `keep_runs on_fail` is read off the daemon's temp dir, not off this setting |
| `log_lines` | int | `2000` | how many log lines the page keeps per service. The terminal dashboard's own `LOG_RING_CAPACITY`, so a browser and a terminal watching one daemon scroll back the same distance. Carried to the page on its `stream` event — the ring it bounds lives in the browser, not here |

Under a v2 config every value arrives typed by the manifest — an int as a JSON number, with
the defaults filled in — and under a v1 block as a string; the program coerces and
range-checks either one in one place and says so in a sentence when it fails.

## Routes

| Route | What it is |
|---|---|
| `GET /` | the page, from `index.html` beside this file |
| `GET /top.mjs` | the client shell: the connection, the clock, the cell probe and the resize |
| `GET /fold.mjs` | the **fold** — a pure, DOM-free, clock-free reducer from wire frames to the board `afkd top` draws |
| `GET /layout.mjs` | the **layout** — a pure, DOM-free function from that board to a grid of cells |
| `GET /keymap.mjs` | the **keymap** — afkd's stock `DEFAULT_KEYS`, transcribed whole and pinned to the Rust by a test |
| `GET /session.mjs` | the **session** — this tab's cursor, folds, filter, modal, overlay and flash, and the dispatch that turns a press into wire commands |
| `GET /input.mjs` | the **key seam** — a browser `keydown` turned into an afkd chord, and the verbs posted back |
| `GET /paint.mjs` | the **painter** — those cells as DOM text, and nothing else |
| `GET /dashboard.css` | the palette, the grid's type and the embedded cell face |
| `GET /stream` | this subscriber's own attach, as an event stream |
| `POST /command` | `{"stream":"<id>","command":"run","service":"nightly"}` → one `command` frame; a lane's capacity is `{"stream":"<id>","command":"queue_parallelism","queue":"ops.heavy","parallelism":3}` |

The program takes one argument form of its own, for asking what a tab opening *now* would be
served out of the run corpus:

```console
$ web_top --backfill <runs_dir> <service> busy|idle|starting
```

The last word is the service's state as the snapshot would have it: `busy`, `idle` (armed, at
rest), or `starting` (not busy, yet an `init` may be running). It is made into a one-entry
snapshot (`busy`, `armed` and `starting` with a `busy_ms` of 1, 0 and 0), read by the relay's own
`snapshot_targets`, so the dump derives *busy* and *at rest* exactly as a tab's does. It prints
the burst as JSONL — one `backfill` / `backfill_log` frame per line — through the same producer
the stream seam calls, reads no stdin and binds no port. `<runs_dir>` is the kept
root, and the runs in flight are read off `$TMPDIR/afkd/runs`, as the relay reads them. A
`<runs_dir>` it cannot read is printed as the `meta.error` line a tab would be flashed, and the
runs in flight follow it. Its cutoff for a run that began after the snapshot (see *The disk
backfill*) is the dump's own start.

Static files are served from this directory by an **allowlist of extensions** — `.html`,
`.mjs`, `.css` — as a single path segment. A nested path, a `..`, this README, the manifest
and the program itself are each a `404`.

### The stream

```text
event: stream    data: {"id":"9f1c…","log_lines":2000}   ← this subscriber's handle, and its ring bound
event: welcome   data: {"afkd":"welcome","proto":1,"daemon":"0.2.95","auth":"none"}
data: {"type":"meta","meta":"snapshot",…}  ← from here on, one verbatim wire frame per line
data: {"type":"event","event":"run_started","service":"nightly"}
: keepalive                                ← every 15 s of quiet
```

and four ways it ends, each with its own event: `refused` (the daemon rejected the
handshake), `closed` (the daemon closed the attach), `bye` (the daemon is shutting down)
and `error` (a wire line past the 64 KiB cap both ends hold).

`POST /command` composes the frame itself from the verb and the service, so a client cannot
smuggle a field onto the wire. A verb outside the control wire's vocabulary is a `400` and
**nothing** is written to the socket; a `stream` id that names no open attach is a `404`.
The lane verb keeps the wire's own pre-rename spelling, `queue_parallelism` with a
`parallelism` field, and carries a lane instead of a service: a `queue` that is not a non-empty
string, or a `parallelism` that is not a JSON integer from 0 to 4294967295 (the wire's `u32`),
is a `400` naming the problem. A bool, a float such as `2.0` and a string are refused, never
coerced. The relay does not clamp to the daemon's bound of 32: the daemon clamps, and answers
with the capacity the lane really holds.

## How it behaves

- **One attach per subscriber, and no model in this process.** The daemon serves each
  connection its own `meta.snapshot`, so a second browser is a second attach rather than a
  second reader of one mid-stream. The relay holds no replay ring: a subscriber the daemon
  pruned gets `closed` and reopens, which is the honest answer rather than a buffer that
  pretends it never missed anything. The **page** keeps the model — `fold.mjs` folds each
  frame into per-service state, log rings and run trees — and this process forwards. It
  composes frames of its own in exactly one place, the disk backfill below.
- **It is told where the socket is and never resolves one itself.** A companion under a
  relocated afkd home has to reach the daemon that started it.
- **Every duration on the wire is relative and daemon-measured.** The relay forwards them
  untouched; a client stamps them against its own clock. The daemon's clock is never
  subtracted from anyone else's.
- **EOF on stdin is the daemon saying stop.** The listener closes, open streams get a final
  `bye`, and the process exits **0** well inside the daemon's five-second grace — a
  `systemctl stop` must not look like a crash. It never reconnects on its own: the daemon
  restarting it and the page reopening its stream are the two moving parts.

## The fold

`fold.mjs` is the board `afkd top` draws, restated for the browser: `fold(board, frame, now)`
is a pure reducer from the wire's `meta.snapshot` + `event` / `log` / `trace` / `meta`
stream to per-service state — the state word and its badge, the trigger and queue metadata,
the four countdown anchors, the run and usage tallies, a bounded log ring and a bounded run
tree — plus `queues(board)`, the daemon's lane table (the snapshot's `lanes`, replaced by each
`meta.lanes`) that the layout reads, and `groups(board)`, its flat bucketing of the services
(the *transitive* group fold belongs with the paint, and lives in `layout.mjs`). A service
that runs as copies (`instances 3`, an `instances auto` pool) keeps one record per copy, as
the wire reports them, and folds into one **family** row beside them
(`crates/tui/src/family.rs`): `rowCards(board)` is what the list shows, `develop ×3` wearing
its most urgent copy's badge, and a key on that row reaches every copy. The tui's
own arms are mirrored one for one, and each cites the file it was read off, because the two
can drift and the citation is what makes that findable.

Two properties it holds on purpose:

- **It imports nothing and reads no clock.** `now` is an argument, exactly the way afkd's own
  core takes timestamps as data, so the module runs under `node --test` as readily as in a
  tab. Every duration on the wire is relative and daemon-measured, so each is converted once
  to an anchor in the caller's own monotonic domain — the daemon's clock is never a term in a
  subtraction.
- **Unknown is ignored, never fatal.** An unknown frame type, event tag, meta tag or field
  folds to nothing and the connection stays up. A newer daemon must not break this page.

Its suite is `fold.test.mjs`, driven by JSONL captured off a real daemon under
`fixtures/` — see [`fixtures/README.md`](fixtures/README.md) for how each file was
recorded and what it holds. Run it with `node --test @afkd/web_top/fold.test.mjs`;
the drift gate's `cargo test` runs it too ([against a real afkd](#against-a-real-afkd)), and
skips loudly on a host with no `node`.

## The layout

`layout.mjs` is the second half of the same idea: `layout(board, {cols, rows, selected, offset,
filter, collapsed, typing, flash, confirm, help, now, version})` returns one array of `{text, fg, bg, dim, bold, width}` cells per
screen row — the title bar and its shed ladder, the host-load strip and its four trend lanes,
the five columns and *their* shed ladder, the service rows with their state marks and the
group rows with their icons, badges, markers, cadences, ages and countdowns, the `Queues`
section, the list footer's five key badges, the run view's footer laid out as the terminal's own column grid, and the two popups
over all of it — the verb-carrying confirm modal and the `?` overlay, each framed by one
`render_popup` that owns the gutter so no call site pads its own body. It is `crates/tui/src/layout.rs`, `legend.rs` and
`shell.rs`'s width family, restated the way the fold restates `model.rs`, with the same
per-arm citations.

Three properties, and the reason for each:

- **Cells, never pixels.** A `width` is a count of *terminal* cells — a wide grapheme carries
  `2` — and every row sums to exactly `cols`. So the painter sizes a row in cells rather than
  trusting the browser's font metrics, and "nothing wraps into a broken row" is a property
  rather than a hope.
- **Roles, never hexes.** A cell names a palette role; `dashboard.css` is the only file that
  turns one into a colour. Those tones are `crates/tui/src/palette.rs`'s night arm (`night` and
  `night_tone`, the `Hue` and `Tone` roles), the look `afkd top` paints at 24-bit on a dark
  ground, plus that ground, and the suite reads them straight out of the Rust and holds the
  stylesheet to exactly those, role by role. The day arm, tuned for a light ground, is not the
  page's look.
- **DOM-free.** It names neither `document` nor `window`; `paint.mjs` does the DOM work and
  makes no layout decision. That split is what lets the whole dashboard be rendered to text
  and diffed against the committed golden screens under `goldens/`.

**The page measures its own cell.** On load, on resize and once the font is ready it probes a
hundred-character span for the monospace advance and the line height, derives `(cols, rows)`
from the viewport, and re-lays out. The terminal sheds against whatever pane it has; this
does the same against the browser window.

**The page carries its own face for the symbols.** A terminal draws `▷`, `▯`, `●` and the box
lines in its monospace face; a browser draws them in whatever face the visitor has, and a
fallback face sizes a shape for text rather than for a cell — one `▷` came out a full em wide,
one `▯` a sliver. So `dashboard.css` embeds *afkd cells*: every symbol the layout draws, and
the box-drawing, block and geometric-shape blocks whole, cut out of DejaVu Sans Mono and
renamed as its license asks. It heads the font stack but claims no text, so the visitor's own
monospace face still draws every letter and sets the rows' metrics. `face.test.mjs` reads the
embedded font back and holds it to the layout; after the layout draws a new symbol, recut it
with `python3 tools/@afkd/web_top/cell-face.py` (fontTools, and DejaVu's TTFs) from the
repository root. Anything still left to a visitor's face — an emoji, a CJK name — is measured
once, then centred on its cells at its own size and shrunk only when its ink is wider than they
are.

Its suites are `layout.test.mjs` — fixture-driven the same way and gated by the same `cargo
test` bridge — plus `keymap.test.mjs`, `session.test.mjs` and `input.test.mjs` beside it. A golden holds the screen as **three planes** — what it says, the palette role
each cell says it in, and its weight-or-band, one letter per cell so the planes read under the
text in any terminal. A cell's look is half its meaning here (the footer's receded badges, the
load chips, the muted column header, the selection bar), and a text-only golden
would pass over a page painted flat. They are regenerated deliberately — `node
@afkd/web_top/layout.test.mjs --write-goldens` — never by the test run.
`paint.test.mjs` and `input.test.mjs` cover the two DOM-touching modules against a **stub**
DOM: a painter that makes no layout decision should need no layout engine to test, and a key
seam that captures rather than steals should need no browser to prove it — the stub is the
sharpest way to say both.

## The keys

The board is pressable. `session.mjs` is the third pure module — a per-tab cursor, fold set,
filter, confirm modal, `?` overlay and flash, plus `press(session, board, chord)`, which is
`shell::translate_key` and `top::top_command` restated: the confirm modal and the help overlay
capture the surface, filter typing is the one non-rebindable arm, and the list resolves through
`global` → `queues` (on a lane row, which it shadows) → `overview`, exactly as the terminal
does. `input.mjs` is the browser half, and the only file here that touches an event.

| Keys | What they do |
|---|---|
| `j`/`k`, `↓`/`↑`, `g`, `G` | move the cursor; the body scrolls to keep it on screen |
| `v` | flip the list between the flat boot view — every service its own row, named in full — and the grouped tree; the cursor rides its row across |
| `b` | the busy lens: only the services running something of their own (`Starting`, `Busy`, `Stopping`, and a run whose `with queue(…)` block waits on a lane) and any `Crashed` one; `busy only (b)` above the footer says it is on |
| `Enter`/`Space` | open or close the selected service's **activity peek** — its run's active branch under its row — or fold the group header under the cursor |
| `h`/`←`, `l`/`→` | fold and unfold a group — from a member too, which moves the cursor onto its header; grouped view only. On a lane row in the `Queues` section they narrow and widen that lane instead |
| `+` / `-` | widen or narrow the selected service's queue lane by one, from the capacity on screen; on a service with no lane, a group header or nothing they say why in the footer, as the terminal does |
| `H` / `L` | fold every group, or open them all; grouped view only |
| `/`, `Esc` | type a needle (the rows narrow as you type), and clear it |
| `s` `x` `t` `r` | start, stop, run now and restart the selected service — or, on a group header, every eligible member behind a confirm |
| `x` on a wedged service | the force-stop gate: `y` sends one `abandon`, `n` and `Esc` send nothing |
| `o` | open the selected **service**'s run view — the tree and the log; `o` or `Esc` closes it |
| `i` | open the selected **service**'s info page; `i` or `Esc` closes it |
| the wheel, on an open info page | scroll it — see below |
| `Ctrl+R` | reload the daemon's config. The page intercepts this chord — see below |
| `?` | the overlay: the terminal's own legend for the view underneath — the list's keys and its four sigils, the info page's, or the shown run pane's |

These are afkd's own chords, not a second set invented for a browser — `t` triggers and `f`
does not, because that is what `DEFAULT_KEYS` binds.

**Keys are captured, never stolen.** The grid takes a key only while it has focus, so the
address bar keeps working; `Ctrl+T`, `Ctrl+W`, `Ctrl+L`, `Ctrl+N`, `Ctrl+C` and `F5` are an
explicit table of the browser's own chords and are neither dispatched nor prevented. `Ctrl+R`
is the one exception: it is afkd's reload, so the page takes it and the tab does **not**
reload. Everything else is `preventDefault`ed only when the page actually acted on it.

**The board never moves optimistically.** A verb is posted to `POST /command` on this tab's
own attach and the row changes when the daemon's answering event arrives — which is what
`afkd top` does for a fire, and what this page does for every verb. So a press that changes
nothing on screen is acknowledged in the footer instead (`Run sent to nightly`, `Starting 3
services`), on the terminal's own four-second flash timer; `abandon` is not, because the modal
already asked, and `Ctrl+R` is not, because the daemon's own reload summary owns that line.
The lane keys post no ack either: the daemon broadcasts the capacity the lane now holds to
every dashboard, and that answer moves the lane's cards and its `Queues` row and flashes
`Queue ops.heavy · capacity set to 3` (or `Queue ops.heavy paused` at 0) on every tab, whoever
pressed the key. A refusal, whether the page's own or the daemon's, opens with `✕ ` as `afkd
top`'s does (`✕ Queue ops.ghost does not exist`, `✕ Reload failed · …`), and a reload that
applied reads bare.

**Every tab is its own.** Each browser gets its own attach, so each gets its own cursor,
needle and fold set. Nothing is persisted and nothing is pushed back to the daemon — `afkd
top` makes folds daemon-held with a `view` frame, and sending one would make two tabs share
one cursor.

## On a phone

A device whose primary pointer is coarse — a touch screen — gets a plain, live, read-only status
list instead: the title bar, the column header and every service flat, each with its live state,
the columns shed to the width as the terminal's would, the connection notice on a line of its
own below them, and the page scrolling natively with a swipe. There are no keys, cursor, views,
`Queues` section, host-load strip or footer, and nothing is ever posted to `/command`, so a phone
cannot change what the daemon is doing. The keys, views and verbs above are desktop-only, and
the device decides rather than the width: a narrow desktop window still gets the terminal grid.

## The info page

`i` on a service opens its detail page: the five `docs/tui-style.md` §1 sections — `Overview`,
`Trigger`, `Activity`, `Usage`, `Health` — over a full-width `About` band when the service
names a `description`, and none at all when it does not. Two columns at 100 cells and wider,
sections packed greedily onto the shorter one, a single column below that. While it is open the
page owns the key surface: the `global` keys live under it, `i` and `Esc` both return to the
list, and everything else is captured and inert, exactly as `translate_info_key` has it.

It diverges from `shell::render_info` on four points, deliberately, because it follows the
card and §1 rather than the Rust — `0655bf03` replaced §1's layout a day after §1 was written
and never updated the doc. The divergences are:

- **Borderless, with one page-wide label column.** The terminal draws bordered panels and
  aligns each panel's values to that panel's own widest label. Here a bold header and a blank
  spacer do the grouping and every value on the page aligns to one column. The cost is visible
  and is in the committed golden: `Diagnostics (swallowed)` is 23 cells, so a 49-cell column
  leaves 23 for a value and `State` and `Queue` really do wrap at 100 cells.
- **A long value wraps; it is never elided.** `section_body_lines` ellipsizes inside its panel.
  Nothing here does, at any width — which is what makes "no value is clipped" a property rather
  than a hope, and why a URL-shaped trigger value keeps its scheme where `infoview::trim_url_tail`
  would shorten it: §1 says a structured trigger value is echoed from the config, verbatim.
- **The page scrolls, on the wheel.** The terminal's info view is a static page. This one wraps,
  so it overflows a 24-row viewport in its single-column form, and the wheel moves it. The
  gesture is the wheel rather than a key because the `info` scope binds no nav action and
  inventing one would make `keymap.mjs`'s transcription of afkd's table a lie.
- **The phrases are elapsed-only.** `ServiceState`'s four anchors are all *durations*, so
  `afkd @<ip:port> top` never imports the daemon's clock skew — which means no time-of-day
  anchor and no last-fire record cross this wire. So `State` reads `Stopped for 5m` where the
  terminal reads `Stopped since 14:03 (5m ago)`, `Next run` reads `in 59m 55s` without its
  `HH:MM` prefix, and the `Started` and `Last run` rows are **absent** rather than guessed at.
  `Activity` spends its rows on what the wire does carry: `Last activity`, `Avg run time` and
  `Total run time`.

One row is here that `infoview.rs` has nowhere: a **stale** service's `Config` row.
`docs/tui-style.md` §7 already says the `(orphan)`/`(stale)` words live in the help legend and
the info view's `Config` row, and the Rust carries only the orphan half; the stale sentence is
written to the same `tag - actionable sentence` shape from the vocabulary the 🕸️ legend note
uses, `stale - restarts on its new config after this run`: it says when the service takes up
its new config (§2), never a key, because the service does it by itself and the operator presses
nothing. Reconciling the terminal's own two surfaces is not this page's to do.

## The run view

`o` on a service opens its **run view** — the combined trace tree and log pane (ADR-0071,
ADR-0076), the surface an operator actually watches a fire in. `o` or `Esc` returns to the list
with the cursor exactly where it was. One pane is on screen at a time and `Tab` swaps which,
which is `split_geometry`'s own frame: the shown pane takes the whole body and the hidden one a
zero-*height* rect. Above it sits the run service's own list row — composed through the same
cells the list composes it with, over the same shed column set, so it says what the list row
says at every width; from the stretch floor (90 cells) up the two are byte-identical, and below
it the header fits the `Service` column to its own name rather than to the widest on the board,
because it is the only row on its screen — and below it the single focus-aware footer.

| Keys | What they do |
|---|---|
| `Tab` | swap the pane on screen; the hint names its destination (`Tab log`, `Tab tree`) |
| `s` | from the tree, scope the log to the cursor's node **and** show it; from the log, toggle that scope in place |
| `o`/`Esc` | back to the list |
| **tree** `j`/`k`, `g` | move the cursor over the node rows; a leaf's body row is never selectable |
| **tree** `h`/`←`, `l`/`→` | collapse, or step to the parent; expand, step to the first child, or reveal a leaf's own output |
| **tree** `Enter`/`Space` | toggle the row's collapse — or, on a `cmd`/`tool` leaf, its body |
| **tree** `H` / `L` | fold every parent, or open them all, overriding the per-kind default |
| **tree** `f`, `G` | toggle following the frontier; jump to it and follow |
| **log** `j`/`k`, `Ctrl+D`/`Ctrl+U`, `PgDn`/`PgUp` | scroll a line, half a page, a page |
| **log** `g`, `G`, `f` | top; bottom and follow; toggle follow |

Scrolling up in the log drops follow and `f` or `G` restores it — which falls out of
`LogScroll`'s two methods rather than being a special case: **up** resolves the current effective
top first (so a scroll off a followed view steps off the bottom, not from row 0) and always
freezes, and **down** re-engages follow the moment it reaches the last page.

The tree pane is `treeview.rs` restated: one DFS pre-order walk, a collapsed node emitting its
own row and skipping its subtree, the per-kind collapse default (an `agent` folds; the
`sandbox ▸ workflow ▸ agent` skeleton does not) with the escape hatch that a **failing** agent
auto-expands so a `✗` is never unreachable, the rollup that puts the worst hidden status on a
collapsed parent, the `↻` a parent reads when its subtree failed but it came back green, and the
right-flushed `OUT`/`TOOK`/`ST` rail that sheds `OUT` below 64 cells and `TOOK` below 44 and
never sheds `ST`. Under a `failed`/`killed` leaf — or one opened with `Enter` — up to five of
that leaf's own output lines show indented beneath it, then a `… N more`. The log pane is
`logview.rs`: the ring wrapped by display width, never elided, with the scope — and only the
scope — in its own title. The `start–end/total` range `logview` composes is deliberately not
painted, because the terminal's split pane does not paint it either ("retained on the neutral
view … but the split pane renders a fixed `Log` label"); the scrollbar down the pane's right
edge is what says where in the ring it is sitting.

It diverges from the terminal on three points, each forced by the wire rather than by taste:

- **No timestamp column and no day marker.** A `Frame::Log` carries `service`/`stream`/`line`/
  `node` and **no stamp**, and the fold stamps each entry with the page's own monotonic clock.
  Rendering `logview`'s civil `HH:MM:SS.mmm` would be the browser's clock wearing the daemon's —
  the same refusal the info page makes for its elapsed-only phrases.
- **The continuation hang is 2 cells, not 13.** `logview::CONT_INDENT` measured the stamp that is
  now absent; 2 is the smallest indent that still reads as a continuation.
- **A running node's ticking `TOOK` is monotonic.** `took_content` measures a running node
  against a civil calendar this page has no clock for, so it reads `now - openedAt` — an instant
  `fold.mjs` stamps beside the wire's civil `at`. A **closed** node still reads its authoritative
  `elapsed_ms`, so only the live estimate rides the substituted clock.

Nothing in the Rust can fail if those three drift back: the terminal has a stamp, so no test
there is about their absence. They are pinned here instead — by this list, and by the committed
goldens, which would move.

## The disk backfill

A run view opened **after** a fire finished is not empty: on each subscriber's attach the relay
reads the daemon's own run corpus off disk and serves it as `backfill` / `backfill_log` frames —
the two wire variants afkd already carries for exactly this — before that subscriber's first live
frame.

It exists because the daemon will not serve the burst here. `host.rs` sends it only to a **TCP**
client, on the reasoning that a local-socket client shares the filesystem and can read the run
dirs itself; a companion is handed the local socket, so the page is the local client and this is
the read it would otherwise never get. The relay's own section mirrors
`crates/wire/src/backfill.rs`, `served_backfill_lines` included, function for function, each one
naming the Rust it was read off:

- the **tree** is that service's run-dir window — newest generation, bounded by the run tree's own
  `TRACE_TREE_CAPACITY` nodes, a fire-less lifecycle dir skipped, replayed oldest → newest;
- the **log** is the `run.log` tail of that window's newest dir, sanitized on this side because
  `BackfillLog` carries the already-clean ring text.

One rule is the relay's own, with no twin in `backfill.rs`, because the relay reads the disk
**after** it forwards the attach snapshot, so a run can begin between the two. A run's trace opens
with a `began` line and closes with an `ended` one:

- for a service the snapshot has **at rest** — its `state` is `armed` — a run with `began` and no
  `ended`, last written after the relay started, began after the snapshot. It is skipped, as a
  fire-less dir is, and its frames arrive live in full; the tree and the log anchor on the newest
  **finished** run, never on a run still writing;
- a `began`-only run **older** than the relay's start is a dead daemon's, one that went away
  mid-run. It is served as the newest run, as `afkd top` shows it, so the page is never quieter
  than the terminal;
- a service in **any other state** — `busy`, `starting`, `stopping`, `checking`, `queued` — is not
  at rest, and its run in flight is still served mid-run. The state is the word, not `busy_ms`: a
  service reads `busy_ms` 0 while it runs its `init` or `cleanup`, and for a run under a
  millisecond old, and such a run began before the snapshot, so its earlier frames never arrive
  live.

A trace with no span lines at all, as most recorded fixtures are, is never in flight.

The corpus has **two roots**, as it does for `afkd top`, and each serves different runs:

- `runs_dir`, `<state dir>/runs` unless the settings name another, is the **kept** root. It holds
  every run of a `keep_runs always` service, and a failed or parked run of a `keep_runs on_fail`
  one.
- `$TMPDIR/afkd/runs` (`/tmp/afkd/runs` when `TMPDIR` is unset) is the **live** root. It holds
  the run in flight of a service that keeps no dir of its own until it ends, which under the
  default `keep_runs on_fail` is every service. A clean run is removed from there when it ends.
  The `TMPDIR` is the daemon's own, since the relay runs with the daemon's environment, and no
  setting moves it.

Both are read for every service and merged as `afkd top` merges them, so a tab opened mid-run is
served the run so far. A run in both, as a failed run is while it is copied from the live root to
the kept one, is read once, from the kept root.

Duplicates between the disk read and the live stream are expected and harmless: an identical
same-id `opened` is a no-op in `fold.mjs`, and the ring's content-keyed seam drops a **busy**
service's re-streamed tail once and then disarms.

**When `runs_dir` cannot be read** the relay serves nothing off it, and still serves the live root.
It never fails to start over it, and the live root is the daemon's own second root, never a
stand-in for a path it cannot read; the verdict is resolved **per attach**, not latched, so a base
that appears later is served without a restart. The live root is never a fault: it is not there
whenever nothing is in flight.

Whether it *says* so depends on which kind of "cannot be read" it is:

- the block **named** a `runs_dir` that is not there, or the base is there and this process may
  not read it — a mistake either way. The relay writes one sentence to stderr at start (which
  reaches the daemon log under `companion @afkd/web_top: err`) and opens each subscriber's burst
  with a `meta.error` naming the path it tried, which the page flashes;
- nobody named it and the default `<state dir>/runs` is simply **not there yet** — the state of
  every install before its first fire. Silent, on both channels. `afkd top` reads the same disk
  and says nothing about it either, and a page that flashed at every tab until the first fire
  would be louder than the terminal over the same state.

## Against a real afkd

Everything above is held to afkd by the drift gate beside this directory, in
[`drift/@afkd/web_top`](../../drift/@afkd/web_top). It installs the release
`tools/pack-release` stages, exactly what an operator gets, into a throwaway `$HOME`, runs it
under a real daemon, and diffs the page's screen against the one `afkd top` paints on a PTY
of the same size, cell for cell. Run it from the repository root:

```console
$ AFKD_SRC=/path/to/afkd AFKD_SITE_SRC=/path/to/afkd.sh cargo test
```

The daemon is the `afkd` first on `PATH` — the install an operator runs, never a build — so
the gate answers whether this page matches the afkd it will meet. `AFKD_SRC` names an afkd
checkout for the checks that read afkd's own source: the keymap and palette transcriptions,
the rail glyph table, the source inventory, the variation-selector scan, and the
`unicode-width` every width here is measured against. `AFKD_SITE_SRC` names an afkd.sh
checkout, whose `public/plugins.json` the index-entry check reads. Without them those checks
skip and say so, which is how the release workflow runs this directory's suites.

## What this card deliberately does not do

- **A few keys are bound and inert.** `q` is one: a page cannot close itself, and `Ctrl+C` is
  the browser's copy. They are listed in the `?` overlay exactly as the terminal lists
  them, and reported unhandled, so the browser keeps them. `o` and `i` on a group header or a
  lane row are a different shape of refusal, and are **partial**: `TreeOpen` and
  `toggle_info_view` both open on the selected *card*, so there is no subject.
- **`H`/`L` in the tree are a blanket override, not a mode.** Both write an explicit override
  onto every parent the tree holds *now*, so a node that opens after the bulk fold takes its own
  per-kind default rather than the bulk choice. The terminal behaves identically, for the same
  reason — its override map is per node id too — and it is worth knowing before it looks like a
  bug the first time an operator opens all and a new agent lands folded.
- **The keymap is `afkd top`'s own, which is built in.** Every terminal runs the same keys, and
  the keymap is not on the control wire, so `keymap.mjs` ships a transcription of afkd's
  `DEFAULT_KEYS` — all 51 rows, all eight scopes, alternates included — pinned to
  `crates/lang/src/keymap.rs` by `keymap.test.mjs`, so a row changed in the Rust is a failing
  test here rather than a page that stopped answering a key. What that buys is the rule it has
  to keep: an action with no chord renders **no hint at all** and takes no key — including the
  reload while the daemon is draining (the one key `afkd top` refuses then), which the input
  side refuses from the same table the footer reads. The operator verbs and lane keys stay; one
  the quitting daemon will not serve flashes the daemon's refusal. A layout whose keyboard
  cannot reach `/` or `?` loses those actions, exactly as it would in a terminal.
- **A group a reload adds opens expanded.** `afkd top` tracks the groups an operator has
  *opened*, seeded with every group the board boots with; this page tracks the ones they have
  *closed*. The two agree on every group the board booted with, which is all of them until a
  reload adds a new one: the terminal shows that one folded, and this page open.
- **A popup dims the backdrop and nothing more.** ratatui unions `DIM` into a cell's modifier,
  which over a bold badge would leave it bold *and* dim; a cell here carries one weight, so a
  receded cell takes `dim` alone.
- **No TCP, no password, on the daemon side.** It attaches to the local unix socket, where
  `auth` is `none`. The `challenge`/password leg of the handshake is not implemented.
- **No reconnect.** A stream that ends is ended. The page says which way it went and waits
  for a reload.
