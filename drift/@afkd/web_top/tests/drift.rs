//! The gate that holds the **shipped `@afkd/web_top` companion** — the relay that puts the
//! daemon's control wire in front of a browser — to a real afkd: the `afk` and `afkd` first on
//! `PATH`, the installed ones and never a build, since a plugin is checked against the afkd it
//! will meet ([`afk_path`], [`afkd_path`]). The legs that read afkd's own source as well want an afkd checkout
//! named by `AFKD_SRC` ([`afkd_src`]), and the leg that reads the plugin index wants an
//! afkd.sh checkout named by `AFKD_SITE_SRC` ([`site_src`]); each skips loudly without one.
//!
//! web_top folds **nothing**, and that is the shape the suite is built around.
//! Every subscriber opens its own attach, every frame that attach reads is forwarded
//! verbatim, and the commands a page posts are keyed back to that subscriber's own socket.
//! So the claims here are about *per-subscriber* behaviour — two snapshots rather than one
//! shared ring, a ceiling that is really a ceiling, a fire that fans to both tabs — which
//! no single-client suite can make.
//!
//! The relay is python3, so every python-driven leg **gates on `python3`** and skips loudly
//! without it ([`python3_available`]).
//!
//! Two shapes of daemon appear, deliberately:
//!
//! - The **real** one, for everything an operator can see: the install, the page, the
//!   streams, the fires they drive and the drain.
//! - A **stub** ([`Stub`]) — a `UnixListener` in a temp dir with the relay spawned as the
//!   test's own child — for the three things a correct daemon cannot show. A conforming
//!   daemon never rejects a correct hello, never writes a line past the wire's own 64 KiB
//!   cap, and never starts a companion whose settings it would have refused at `validate`.
//!   Being the parent is the only honest oracle for all three.
//!
//! Every blocking read is bounded by a deadline or a socket timeout: a frame that never
//! arrives must **fail**, not hang. No network anywhere — the only sockets are the daemon's
//! own and a loopback listener the relay binds.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use tempfile::TempDir;

// --- the shipped tree --------------------------------------------------------------

/// The relay's name, as the manifest spells it and every verb reads it back.
const NAME: &str = "@afkd/web_top";

/// The relay's root — the directory `afk install` takes, whose path this crate's own
/// mirrors under `drift/`. Canonicalized, because the install report echoes the resolved path
/// and the test compares against it.
fn plugin_root() -> PathBuf {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../@afkd/web_top");
    std::fs::canonicalize(root).expect("the shipped relay resolves")
}

/// The version the shipped manifest declares — **parsed**, so a version bump moves the
/// plugin and not this file.
fn manifest_version() -> String {
    let manifest =
        std::fs::read_to_string(plugin_root().join("afkd-plugin.toml")).expect("the manifest");
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .expect("the manifest declares a version")
}

/// The release after `version` in its minor digit, `0.1.4` → `0.2.0`: the version the update
/// leg's second tarball declares, derived rather than written down so that a bump of the
/// shipped manifest can never make "newer" name the version already installed.
fn next_minor(version: &str) -> String {
    let mut digits = version.split('.').map(|digit| {
        digit
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("{version} is not a dotted version"))
    });
    let major = digits.next().expect("a major digit");
    let minor = digits.next().expect("a minor digit");
    format!("{major}.{}.0", minor + 1)
}

// --- the fixtures ------------------------------------------------------------------

/// A v2 config tree: `daemon.afk`'s whole text, and each package's name with the whole text
/// of its `<package>/<package>.afk`. Every file spells its own imports, so what a leg loads is
/// exactly what it reads here.
struct Tree<'a> {
    main: &'a str,
    packages: &'a [(&'a str, &'a str)],
}

/// Two services the relay has to carry.
///
/// The fired one is **packaged and wide-glyph on purpose**: its name has to survive the
/// snapshot frame, a `POST /command` body, the frame the relay composes from it and the
/// daemon's own `[name]`-prefixed log lines — and its `group` is a prefix of its own
/// qualified name. A v2 name is ASCII, so the wide glyphs ride its description and the line
/// it prints. `never` is the negative control nothing ever fires, so a command that must not
/// reach the wire has a file on disk to be absent. The fired one keeps every run, because the
/// backfill legs read its fire's corpus off `<state>/runs`, where the default `keep_runs on_fail`
/// leaves nothing of a clean run.
const SERVICES: Tree = Tree {
    main: r#"import "afkd"; import "svc:manual"

import "ops"

never :: service(manual) {
  on_run proc(run: afkd.Run) {
    $ touch never.txt
  }
}
"#,
    packages: &[(
        "ops",
        r#"import "afkd"; import "svc:manual"

kanshi :: service(manual) {
  description "ウェブ — the wide one"
  keep_runs   Always

  on_run proc(run: afkd.Run) {
    $ touch fired.txt
    $ echo ライン one
  }
}
"#,
    )],
};

/// `palette.rs`'s `Hue::Alarm` at 24-bit — the hue a service's mark turns once a fire of its
/// since the last arm has failed, which is how a leg waits for the terminal to have folded that
/// failure.
const ALARM: vt100::Color = vt100::Color::Rgb(0xf7, 0x76, 0x8e);

/// The fired service's fully-qualified name, as the wire carries it.
const BUSY: &str = "ops.kanshi";

/// [`SERVICES`] with the fired service under the default `keep_runs on_fail`, so a run of it
/// lives under the daemon's `$TMPDIR` while it runs and reaches `<state>/runs` only if it fails.
///
/// Its run holds itself in flight: the echo gives the tree a step and the log a line, the
/// `until` waits for the leg to create [`HOLD_FILE`], and the `test` fails the run when the
/// leg has created [`FAIL_FILE`]. Both files are read off the run's cwd, the daemon's `$HOME`.
const ON_FAIL_SERVICES: Tree = Tree {
    main: SERVICES.main,
    packages: &[(
        "ops",
        r#"import "afkd"; import "svc:manual"

kanshi :: service(manual) {
  description "ウェブ — the wide one"

  on_run proc(run: afkd.Run) {
    $ echo ライン one
    $ until [ -e release ]; do sleep 0.05; done
    $ test ! -e broken
  }
}
"#,
    )],
};

/// The file whose creation in `$HOME` lets an [`ON_FAIL_SERVICES`] run past its hold.
const HOLD_FILE: &str = "release";

/// The file whose presence in `$HOME` fails an [`ON_FAIL_SERVICES`] run at its last step.
const FAIL_FILE: &str = "broken";

/// The hold step's label, as the run's tree and its `run.log` name it.
const HOLD_STEP: &str = "until [ -e release ]; do sleep 0.05; done";

/// A home whose config directory holds `tree` and nothing else.
fn v2_home_with(tree: &Tree) -> TempDir {
    let home = TempDir::new().expect("tempdir");
    let config = config_dir(home.path());
    std::fs::create_dir_all(&config).expect("mk the config dir");
    std::fs::write(daemon_afk(home.path()), tree.main).expect("write daemon.afk");
    for (package, body) in tree.packages {
        let dir = config.join(package);
        std::fs::create_dir_all(&dir).expect("mk the package dir");
        std::fs::write(dir.join(format!("{package}.afk")), body).expect("write the package");
    }
    home
}

/// A home holding `tree`, with the shipped relay installed and `settings` as its settings
/// file: under a v2 config installing is what runs it (reference §13.1), so this is the whole of
/// what a daemon spawned here needs.
fn relay_home(tree: &Tree, settings: &str) -> TempDir {
    let home = v2_home_with(tree);
    let (out, err, code) = install_relay(home.path());
    assert_eq!(code, Some(0), "installing the shipped relay: {out}{err}");
    write_settings_file(home.path(), settings);
    home
}

/// What the release ships, every path relative to the plugin: [`staged_release`] stages
/// exactly these, and the workflow's archive listing is the same list. The two licence texts
/// sort first, because uppercase sorts before lowercase bytewise.
const RELEASE_TREE: [&str; 13] = [
    "LICENSE-APACHE",
    "LICENSE-MIT",
    "afkd-plugin.toml",
    "dashboard.css",
    "fold.mjs",
    "index.html",
    "input.mjs",
    "keymap.mjs",
    "layout.mjs",
    "paint.mjs",
    "session.mjs",
    "top.mjs",
    "web_top",
];

/// Stage the release `tools/pack-release` packs under `dst` — the relay, the page, its
/// stylesheet and the modules it loads, the two licence texts, and none of the suites,
/// fixtures or goldens — and return the staged `afkd-web_top/`.
fn staged_release(dst: &Path) -> PathBuf {
    let status = Command::new(plugin_root().join("../../tools/pack-release"))
        .arg("web_top")
        .arg(dst)
        .status()
        .expect("run tools/pack-release");
    assert!(status.success(), "tools/pack-release web_top");
    dst.join("afkd-web_top")
}

/// Every path under `dir`, relative and sorted, directories included.
fn tree_of(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("a directory entry").path();
            let rel = path.strip_prefix(root).expect("under root");
            out.push(rel.to_string_lossy().into_owned());
            if path.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Install the shipped relay into `home` through the real verb, from the staged release: the
/// tree an operator's install places, not the checkout with its suites.
fn install_relay(home: &Path) -> (String, String, Option<i32>) {
    let staging = TempDir::new().expect("a staging dir");
    let release = staged_release(staging.path());
    let out = run_subcommand_args(home, &["install", &release.display().to_string()]);
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

/// A free loopback port, taken by binding an ephemeral one and closing it. Used only where
/// the **same** address must be served twice.
fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let port = listener.local_addr().expect("local_addr").port();
    drop(listener);
    port
}

// --- budgets ------------------------------------------------------------------------

/// How long a daemon-log line, a page reply or a child's exit may take. Generous, because
/// it bounds a failure rather than timing a success.
const BUDGET: Duration = Duration::from_secs(20);

/// The per-read timeout on every socket this file opens, so a peer that goes quiet fails
/// the leg at its own deadline instead of wedging the test binary.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

// --- the daemon ----------------------------------------------------------------------

/// Poll the daemon log until it holds `needle`, up to `budget`, returning what it holds.
fn wait_for_daemon_log(home: &Path, needle: &str, budget: Duration) -> String {
    let deadline = Instant::now() + budget;
    loop {
        let log = std::fs::read_to_string(daemon_log(home)).unwrap_or_default();
        if log.contains(needle) || Instant::now() >= deadline {
            return log;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The port the relay's own serving line announced, off whatever pumped it.
///
/// Confined to that **one line**: the daemon pumps the companion's two streams
/// independently, so a stderr sentence can land after the serving line in the same
/// millisecond — and a search that ran to the end of the log would then read its last colon
/// instead of the port's.
fn serving_port(text: &str) -> Option<u16> {
    text.rsplit_once("serving http://")
        .and_then(|(_, rest)| rest.lines().next())
        .and_then(|line| line.rsplit_once(':'))
        .map(|(_, digits)| {
            digits
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|digits| digits.parse().ok())
}

/// Start a headless daemon over `tree` with the relay installed under `settings`, and wait for
/// the page it serves. Returns the daemon, its `$HOME`, and the port the relay bound.
fn daemon_serving(tree: &Tree, settings: &str) -> (StreamingDaemon, TempDir, u16) {
    let dir = relay_home(tree, settings);
    let daemon = spawn_headless_streaming(dir.path(), &[]);
    let port = relay_port(dir.path());
    (daemon, dir, port)
}

/// The port the relay announced into `home`'s daemon log, or a panic quoting the log.
fn relay_port(home: &Path) -> u16 {
    let log = wait_for_daemon_log(home, "serving http://", BUDGET);
    serving_port(&log).unwrap_or_else(|| panic!("the relay never announced a port:\n{log}"))
}

// --- a minimal HTTP client -----------------------------------------------------------

/// One HTTP/1.1 exchange against the relay: send `request`, read to EOF, and split the
/// reply into its status code, its headers and its body. `Connection: close` on the way out
/// is what makes "read to EOF" the whole answer.
fn http(port: u16, request: &str) -> (u16, String, String) {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).expect("the relay's listener accepts a connection");
    stream.set_read_timeout(Some(BUDGET)).expect("read timeout");
    stream
        .write_all(request.as_bytes())
        .expect("write the request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read the whole reply");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("the reply has no header/body split:\n{text}"));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("the reply has no status code:\n{head}"));
    (status, head.to_string(), body.to_string())
}

fn get(port: u16, path: &str) -> (u16, String, String) {
    http(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"),
    )
}

/// `POST /command` with `body` — the exact shape the page's own client sends.
fn post_command(port: u16, body: &serde_json::Value) -> (u16, String) {
    post_body(port, &body.to_string())
}

/// [`post_command`] with the body's bytes as given, for a JSON spelling `serde_json` would not
/// write itself — an exponent, say.
fn post_body(port: u16, body: &str) -> (u16, String) {
    let (status, _, reply) = http(
        port,
        &format!(
            "POST /command HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    (status, reply)
}

// --- the event stream ---------------------------------------------------------------

/// `GET /stream`, held open on a socket with a read deadline.
///
/// The relay's own signals are **named** events (`stream`, `welcome`, `refused`, `closed`,
/// `bye`, `error`) and every unnamed one is a verbatim control-wire frame, so this reader
/// keeps the distinction rather than flattening it — the difference is the whole contract.
struct Sse {
    reader: BufReader<TcpStream>,
    status: u16,
}

impl Sse {
    /// Open the stream and consume its status line and headers.
    fn open(port: u16) -> (Sse, Vec<String>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to the stream");
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .expect("read timeout");
        stream
            .write_all(b"GET /stream HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .expect("write the request");
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .expect("read the status line");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or_else(|| panic!("GET /stream has no status code: {status_line}"));
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).expect("read a header line");
            if read == 0 || line.trim().is_empty() {
                break;
            }
            headers.push(line.trim().to_string());
        }
        (Sse { reader, status }, headers)
    }

    /// Open the stream and assert it was admitted.
    fn admitted(port: u16) -> Sse {
        let (sse, headers) = Sse::open(port);
        assert_eq!(sse.status, 200, "GET /stream was refused: {headers:?}");
        assert!(
            headers
                .iter()
                .any(|h| h.eq_ignore_ascii_case("Content-Type: text/event-stream")),
            "an event stream says so in its headers: {headers:?}"
        );
        sse
    }

    /// The next line, or `None` once `deadline` passes or the stream ends.
    fn line(&mut self, deadline: Instant) -> Option<String> {
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => return None,
                Ok(_) => return Some(line.trim_end().to_string()),
                // A quiet stream is not a dead one: the read timeout is short so the
                // deadline, not the socket, decides when this leg gives up.
                Err(_) if Instant::now() < deadline => continue,
                Err(_) => return None,
            }
        }
    }

    /// The next `(event, payload)` pair: `None` for the unnamed events that carry a
    /// verbatim wire frame, `Some(name)` for the relay's own. Keepalive comments are
    /// skipped — they are the absence of news, not news.
    fn next(&mut self, budget: Duration) -> Option<(Option<String>, String)> {
        let deadline = Instant::now() + budget;
        let mut named = None;
        while let Some(line) = self.line(deadline) {
            if let Some(name) = line.strip_prefix("event: ") {
                named = Some(name.to_string());
            } else if let Some(payload) = line.strip_prefix("data: ") {
                return Some((named, payload.to_string()));
            }
        }
        None
    }

    /// The next named event and its payload, or a panic naming what did arrive.
    fn named(&mut self, budget: Duration) -> (String, serde_json::Value) {
        match self.next(budget) {
            Some((Some(name), payload)) => (
                name,
                serde_json::from_str(&payload)
                    .unwrap_or_else(|e| panic!("an event payload is not JSON ({e}): {payload}")),
            ),
            Some((None, payload)) => panic!("expected a named event, got a wire frame: {payload}"),
            None => panic!("no event arrived inside {budget:?}"),
        }
    }

    /// The next verbatim wire frame, decoded — named events in between are skipped.
    fn frame(&mut self, budget: Duration) -> serde_json::Value {
        let deadline = Instant::now() + budget;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            match self.next(Duration::from_millis(500)) {
                Some((None, payload)) => {
                    return serde_json::from_str(&payload).unwrap_or_else(|e| {
                        panic!("a forwarded frame is not JSON ({e}): {payload}")
                    });
                }
                Some((Some(name), payload)) => seen.push(format!("{name}: {payload}")),
                None => continue,
            }
        }
        panic!("no wire frame arrived inside {budget:?}; the stream said {seen:?}");
    }

    /// Frames until `pred` holds over one, or a panic naming what did arrive.
    fn frame_matching(
        &mut self,
        budget: Duration,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let deadline = Instant::now() + budget;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let frame = self.frame(deadline.saturating_duration_since(Instant::now()));
            if pred(&frame) {
                return frame;
            }
            seen.push(frame);
        }
        panic!("no matching frame inside {budget:?}; the stream carried {seen:#?}");
    }

    /// This subscriber's handshake: its id, and the welcome. The two things every stream
    /// opens with, in the order the relay fixes.
    fn handshake(&mut self) -> String {
        self.handshake_with_welcome().0
    }

    /// [`handshake`](Self::handshake), keeping the welcome itself rather than dropping it.
    /// The drift leg renders the page's header off `welcome["daemon"]` — the one field
    /// `top.mjs` reads off the handshake — so the version it holds against `afkd top`'s is
    /// the daemon's own answer and not a literal this file would have to bump.
    fn handshake_with_welcome(&mut self) -> (String, serde_json::Value) {
        let (event, payload) = self.named(BUDGET);
        assert_eq!(event, "stream", "a stream opens with its own id: {payload}");
        let id = payload["id"]
            .as_str()
            .unwrap_or_else(|| panic!("the stream id is not a string: {payload}"))
            .to_string();
        assert_eq!(
            id.len(),
            16,
            "the id is 16 hex characters, not something a tab next door could count to: {id}"
        );
        assert!(
            id.chars().all(|c| c.is_ascii_hexdigit()),
            "the id is hex: {id}"
        );
        // The ring bound the page's fold needs before the first frame lands, settled from
        // `log_lines` — so a page never has to guess how far back it may scroll.
        assert!(
            payload["log_lines"].as_u64().is_some_and(|n| n > 0),
            "the id comes with the fold's ring bound: {payload}"
        );
        let (event, welcome) = self.named(BUDGET);
        assert_eq!(
            event, "welcome",
            "…then the daemon's own welcome: {welcome}"
        );
        assert_eq!(
            welcome["afkd"], "welcome",
            "the welcome crosses verbatim: {welcome}"
        );
        (id, welcome)
    }

    /// Collect every verbatim wire frame this stream forwards, appending each one's raw
    /// payload to `into`, until `pred` holds over one or `budget` elapses. Returns whether
    /// `pred` ever held.
    ///
    /// Raw, because the drift leg's whole input is the JSONL a browser's fold would have
    /// seen — a re-serialization would be this file's spelling of the wire rather than the
    /// daemon's. Named events are counted out: they are the relay's own signals, and the
    /// page hands them nowhere near `fold`.
    fn collect_frames(
        &mut self,
        budget: Duration,
        into: &mut Vec<String>,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> bool {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            let Some((named, payload)) = self.next(Duration::from_millis(250)) else {
                continue;
            };
            if named.is_some() {
                continue;
            }
            let frame: serde_json::Value = serde_json::from_str(&payload)
                .unwrap_or_else(|e| panic!("a forwarded frame is not JSON ({e}): {payload}"));
            into.push(payload);
            if pred(&frame) {
                return true;
            }
        }
        false
    }

    /// Whether the stream ends inside `budget`, taking any final event on the way.
    fn ends_within(&mut self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            if self.line(deadline).is_none() {
                return true;
            }
        }
        false
    }
}

/// `GET /stream` expecting a **refusal**: the status, and the sentence that came with it.
///
/// Bounded by its own deadline rather than by EOF, because an admitted stream never ends:
/// a ceiling that stopped refusing has to **fail** this leg on the status, not hang it on
/// a body that keeps arriving.
fn refused_stream(port: u16) -> (u16, String) {
    let (mut sse, _) = Sse::open(port);
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut body = String::new();
    while Instant::now() < deadline {
        match sse.line(deadline) {
            Some(line) => {
                body.push_str(&line);
                body.push('\n');
            }
            None => break,
        }
    }
    (sse.status, body)
}

// --- the stub daemon ------------------------------------------------------------------

/// The relay spawned as the **test's own child**, against a hand-built daemon.
///
/// It carries a `Drop` that ends and reaps the child, so a failed assertion cannot leak a
/// process still holding a port.
struct Stub {
    dir: TempDir,
    listener: UnixListener,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Receiver<String>,
}

impl Stub {
    /// Bind a socket, spawn the relay against it, and send it `hello(socket)` — which is a
    /// closure so a leg can hand it a malformed line or an impossible setting.
    fn spawn(hello: impl FnOnce(&Path) -> String) -> Stub {
        let dir = TempDir::new().expect("tempdir");
        let socket = dir.path().join("sock");
        let listener = UnixListener::bind(&socket).expect("bind the stub's control socket");
        listener
            .set_nonblocking(true)
            .expect("a bounded accept, never a blocking one");

        let stderr = std::fs::File::create(dir.path().join("stderr.log")).expect("stderr log");
        let mut cmd = Command::new(python3_path());
        clear_layout_env(&mut cmd)
            .arg(plugin_root().join("web_top"))
            .current_dir(plugin_root())
            .env("HOME", dir.path())
            // Pin the live run root too, so the stub's relay never serves a run this host has
            // in flight.
            .env("TMPDIR", temp_root(dir.path()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        let mut child = cmd.spawn().expect("spawn the shipped relay");

        // stdout is pumped into a channel, so every read of it is bounded by a recv
        // timeout rather than by the child's willingness to speak.
        let out = child.stdout.take().expect("piped stdout");
        let (tx, stdout) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });

        let mut stub = Stub {
            stdin: child.stdin.take(),
            child: Some(child),
            stdout,
            listener,
            dir,
        };
        let line = hello(&socket);
        stub.write_stdin(&line);
        stub
    }

    /// The ordinary `hello`: the manifest's proto 2, this plugin's name, the stub's socket,
    /// `settings`.
    fn spawn_with(settings: serde_json::Value) -> Stub {
        Stub::spawn(|socket| {
            serde_json::json!({
                "call": "hello",
                "proto": 2,
                "name": NAME,
                "socket": socket,
                "settings": settings,
            })
            .to_string()
        })
    }

    fn write_stdin(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("the child's stdin is open");
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .expect("write to the child's stdin");
        stdin.flush().expect("flush the child's stdin");
    }

    /// The next line the child wrote to stdout, or `None` at its deadline — a child that
    /// went quiet **and** one that died both read as "nothing came".
    fn stdout_line(&self, budget: Duration) -> Option<String> {
        self.stdout.recv_timeout(budget).ok()
    }

    /// Read and check the `hello` reply, which is the only protocol the pipe carries.
    fn expect_hello_reply(&self) {
        let line = self
            .stdout_line(BUDGET)
            .unwrap_or_else(|| panic!("the relay never answered the `hello`:\n{}", self.stderr()));
        let reply: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("the reply is not JSON ({e}): {line}"));
        assert_eq!(
            reply,
            serde_json::json!({"ok": true, "proto": 2}),
            "the `hello` reply is the one the protocol fixes"
        );
    }

    /// The port the relay announced on its serving line.
    fn serving_port(&self) -> u16 {
        let line = self
            .stdout_line(BUDGET)
            .unwrap_or_else(|| panic!("the relay never announced a port:\n{}", self.stderr()));
        serving_port(&line).unwrap_or_else(|| panic!("no port on the serving line: {line}"))
    }

    /// Accept one attach, bounded, and answer its `hello` with `reply`.
    fn handshake(&self, reply: serde_json::Value) -> Wire {
        let deadline = Instant::now() + BUDGET;
        let mut wire = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break Wire::new(stream),
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("the relay never attached ({e}):\n{}", self.stderr()),
            }
        };
        let hello = wire.recv();
        assert_eq!(
            hello,
            serde_json::json!({"afkd": "hello", "proto": 1}),
            "every subscriber's attach opens with the handshake the wire fixes"
        );
        wire.send(&reply);
        wire
    }

    /// Everything the child has written to stderr so far.
    fn stderr(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("stderr.log")).unwrap_or_default()
    }

    /// The child's exit code, or a panic if it outlives `budget` — a hang must fail.
    fn exit_code(&mut self, budget: Duration) -> i32 {
        let child = self.child.as_mut().expect("the child is not reaped yet");
        let deadline = Instant::now() + budget;
        loop {
            match child.try_wait().expect("wait on the child") {
                Some(status) => {
                    self.child.take();
                    return status.code().unwrap_or_else(|| {
                        panic!("the relay was signalled, not exited:\n{}", self.stderr())
                    });
                }
                None if Instant::now() >= deadline => {
                    panic!(
                        "the relay is still running after {budget:?}:\n{}",
                        self.stderr()
                    )
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The stub's side of one attach: one reader, one writer, both bounded.
struct Wire {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Wire {
    fn new(stream: UnixStream) -> Wire {
        stream
            .set_read_timeout(Some(BUDGET))
            .expect("a bounded read on the stub's wire");
        let writer = stream.try_clone().expect("clone the stub's wire");
        Wire {
            reader: BufReader::new(stream),
            writer,
        }
    }

    fn recv(&mut self) -> serde_json::Value {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).expect("read a frame");
        assert!(read > 0, "the relay closed the wire mid-conversation");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("a frame is not JSON ({e}): {line}"))
    }

    fn send(&mut self, frame: &serde_json::Value) {
        self.send_raw(&frame.to_string());
    }

    fn send_raw(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .expect("write a frame");
        self.writer.flush().expect("flush the wire");
    }
}

// --- the tap ---------------------------------------------------------------------------

/// One attach's upstream half, the daemon end a client's lines are written to.
type Upstream = Arc<Mutex<UnixStream>>;

/// A line-faithful proxy in front of a **real** daemon's control socket, for the one thing no
/// key of afkd top's can do: make it the asker of a command the daemon refuses. The daemon
/// answers a refusal to the asking connection alone, so a leg runs afkd top with its state dir
/// here ([`Tap::state_home`]) and writes the command onto afkd top's own upstream with
/// [`Tap::inject`]. Every byte afkd top reads is the daemon's: that half is a pure copy.
///
/// Its `Drop` stops the accept loop, so a finished leg leaves no thread blocked on the socket.
struct Tap {
    dir: TempDir,
    attached: Arc<Mutex<Option<Upstream>>>,
    stop: Arc<AtomicBool>,
}

impl Tap {
    /// Bind `<tap>/afkd/sock` and forward every attach on it to `daemon_sock`.
    fn forwarding_to(daemon_sock: PathBuf) -> Tap {
        let dir = TempDir::new().expect("a tempdir for the tap");
        let state = dir.path().join("afkd");
        std::fs::create_dir(&state).expect("the tap's state dir");
        let listener = UnixListener::bind(state.join("sock")).expect("bind the tap's socket");
        listener
            .set_nonblocking(true)
            .expect("a bounded accept, so the tap can be stopped");
        let attached: Arc<Mutex<Option<Upstream>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (latest, stopped) = (Arc::clone(&attached), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        client
                            .set_nonblocking(false)
                            .expect("a blocking client half");
                        let daemon =
                            UnixStream::connect(&daemon_sock).expect("the tap reaches the daemon");
                        *latest.lock().expect("the tap's attach") =
                            Some(Tap::forward(client, daemon));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Tap {
            dir,
            attached,
            stop,
        }
    }

    /// Pump one attach both ways and hand back its upstream. The daemon's half is copied
    /// byte for byte; the client's is written a whole line at a time under the upstream's
    /// lock, so a line [`Tap::inject`] writes can never land inside one of the client's.
    fn forward(client: UnixStream, daemon: UnixStream) -> Upstream {
        let mut down = daemon.try_clone().expect("clone the daemon half");
        let mut to_client = client.try_clone().expect("clone the client half");
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut down, &mut to_client);
            let _ = to_client.shutdown(std::net::Shutdown::Write);
        });
        let upstream = Arc::new(Mutex::new(daemon));
        let writer = Arc::clone(&upstream);
        std::thread::spawn(move || {
            let mut lines = BufReader::new(client);
            let mut line = String::new();
            while matches!(lines.read_line(&mut line), Ok(n) if n > 0) {
                if writer
                    .lock()
                    .expect("the tap's upstream")
                    .write_all(line.as_bytes())
                    .is_err()
                {
                    return;
                }
                line.clear();
            }
            let _ = writer
                .lock()
                .expect("the tap's upstream")
                .shutdown(std::net::Shutdown::Write);
        });
        upstream
    }

    /// The `XDG_STATE_HOME` that resolves afkd's socket to the tap's.
    fn state_home(&self) -> &Path {
        self.dir.path()
    }

    /// Write `frame` onto the latest attach's upstream as one line, as if its client sent it.
    fn inject(&self, frame: &serde_json::Value) {
        let upstream = self
            .attached
            .lock()
            .expect("the tap's attach")
            .clone()
            .expect("a client attached through the tap");
        let mut upstream = upstream.lock().expect("the tap's upstream");
        upstream
            .write_all(format!("{frame}\n").as_bytes())
            .expect("write the injected line");
        upstream.flush().expect("flush the injected line");
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// --- the legs --------------------------------------------------------------------------

#[test]
fn the_verbs_accept_the_shipped_manifest() {
    // AC1, in both directions. `install` places the tree, `plugins` reads the manifest
    // back, `validate` takes a settings file naming every declared setting (a key it does
    // not declare is `a_v2_settings_file_the_manifest_refuses_never_starts_the_relay`'s), and
    // `doctor` is the surface that sees the plugin: silent and **green** while the manifest
    // is sound, and the thing that names the file the moment it is not.
    //
    // A companion declares no host requirements — `plugins.rs` says so where it builds the
    // kind ("`[config]` has no `requires` twin, so `doctor` does not probe a companion's
    // tools") — so a companion row in a green `doctor` would mean editing a crate, which
    // this card forbids. Ungated on python: installing runs nothing, which is the same
    // claim as "no toolchain on the host".
    let dir = v2_home_with(&SERVICES);
    let (out, err, code) = install_relay(dir.path());
    assert_eq!(code, Some(0), "{out}{err}");

    let version = manifest_version();
    assert!(
        out.contains(&format!("Installed {NAME} {version} (companion)")),
        "the report names the scoped spelling, the version and the shape: {out}"
    );

    let listed = run_subcommand_args(dir.path(), &["plugins"]);
    let listing = String::from_utf8_lossy(&listed.stdout).into_owned();
    let row = listing
        .lines()
        .find(|line| line.split_whitespace().next() == Some(NAME))
        .unwrap_or_else(|| panic!("`afk plugins` never listed {NAME}:\n{listing}"));
    let cells: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(
        cells.get(1).copied(),
        Some(version.as_str()),
        "the listing reads the manifest's version back: {row}"
    );
    assert_eq!(
        cells.get(2).copied(),
        Some("companion"),
        "…under the shape the daemon runs: {row}"
    );

    // Exactly the release is placed, two levels down, with the program still executable —
    // and there is no build step, so what is placed is what runs. The fold, the keymap, the
    // layout, the session, the key seam, the painter and the stylesheet travel with it: a
    // page whose `import` lands on a 404 is a blank screen, and the two licence texts go
    // with it, as every release carries them. The suites, the recorded
    // captures, the golden screens and the README do not: they are this repository's, and
    // an operator's plugins directory is not where they belong.
    let placed = plugins_root(dir.path()).join("@afkd").join("web_top");
    assert_eq!(
        tree_of(&placed),
        RELEASE_TREE,
        "the install placed exactly the release"
    );
    for absent in [
        "README.md",
        "fixtures",
        "goldens",
        "testkit.mjs",
        "fold.test.mjs",
    ] {
        assert!(!placed.join(absent).exists(), "the install placed {absent}");
    }
    let exec = placed.join("web_top");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&exec)
        .expect("stat the program")
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o111,
        0o111,
        "the executable bit survives the install"
    );

    // Every declared setting validates.
    write_settings_file(
        dir.path(),
        "listen \"127.0.0.1:8771\"\nmax_clients 4\nruns_dir \"/tmp/afkd-runs\"\nlog_lines 500\n",
    );
    let ok = run_subcommand_args(dir.path(), &["validate"]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "every declared setting validates: {}{}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(
        run_subcommand_args(dir.path(), &["doctor"]).status.code(),
        Some(0),
        "a sound manifest leaves `doctor` green"
    );

    // …and the other half of the doctor clause: skew the **placed** manifest's `proto` and
    // `doctor` is the surface that names the file. That is the whole of what `doctor` can
    // say about a companion today, and it is a positive claim rather than a shed one.
    let manifest = placed.join("afkd-plugin.toml");
    let skewed = std::fs::read_to_string(&manifest)
        .expect("the placed manifest")
        .replace("proto = 2", "proto = 99");
    std::fs::write(&manifest, skewed).expect("skew the placed manifest");
    let broken = run_subcommand_args(dir.path(), &["doctor"]);
    let report = String::from_utf8_lossy(&broken.stdout).into_owned()
        + &String::from_utf8_lossy(&broken.stderr);
    assert_eq!(broken.status.code(), Some(1), "a skewed manifest is a red");
    assert!(
        report.contains(&manifest.display().to_string())
            && report.contains("declares plugin protocol 99")
            && report.contains("requires manifest v2 (proto = 2)"),
        "…naming the manifest and both versions: {report}"
    );
}

// --- manifest v2 -------------------------------------------------------------------------

/// A v2 `daemon.afk` with two services and **no line about the companion**: under a v2
/// config installing is what runs it (reference §13.1), so nothing here names it.
const V2_MAIN: &str = "\
     import \"afkd\"\nimport \"svc:interval\"\nimport \"svc:manual\"\n\n\
     tick :: service(interval) {\n  every 1h\n\n  on_run proc(run: afkd.Run) {\n    $ true\n  }\n}\n\n\
     hello :: service(manual) {\n  on_run proc(run: afkd.Run) {\n    $ echo ライン one\n  }\n}\n";

/// A home whose config directory holds [`V2_MAIN`] and nothing else.
fn v2_home() -> TempDir {
    v2_home_with(&Tree {
        main: V2_MAIN,
        packages: &[],
    })
}

/// `<config dir>/plugins/@afkd/web_top.afk` — the relay's settings under a v2 config,
/// beside its install directory `plugins/@afkd/web_top/`.
fn settings_file(home: &Path) -> PathBuf {
    plugins_root(home).join(format!("{NAME}.afk"))
}

/// Write the relay's v2 settings file.
fn write_settings_file(home: &Path, body: &str) {
    let path = settings_file(home);
    std::fs::create_dir_all(path.parent().expect("has parent")).expect("mk the scope dir");
    std::fs::write(path, body).expect("write the settings file");
}

/// `n` or more serving lines in `home`'s daemon log, the last one's port — a restarted relay
/// announces again, and only the newest line is the address it serves now.
fn nth_relay_port(home: &Path, n: usize) -> u16 {
    let deadline = Instant::now() + BUDGET;
    loop {
        let log = std::fs::read_to_string(daemon_log(home)).unwrap_or_default();
        if log.matches("serving http://").count() >= n {
            return serving_port(&log)
                .unwrap_or_else(|| panic!("no port on the serving line:\n{log}"));
        }
        assert!(
            Instant::now() < deadline,
            "the relay never announced a port {n} time(s):\n{log}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_daemon_runs_the_relay_from_its_v2_settings_file_and_restarts_it_on_reload() {
    // The card's first criterion against a real daemon: under a v2 config, installing is
    // what runs the relay, and `plugins/@afkd/web_top.afk` is what configures it. The port
    // is `:0`, so the page is only reachable at all if the file's `listen` crossed; the two
    // ints are left out, so the `log_lines` the page is told is the default; and `runs_dir`
    // names an absolute path that is not
    // there, with a wide-glyph segment and a space in it, which the relay has to quote back
    // byte for byte in its sentence and in the refusal every tab is sent.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let home = v2_home();
    let (out, err, code) = install_relay(home.path());
    assert_eq!(code, Some(0), "installing the shipped relay: {out}{err}");
    let missing = home.path().join("ラン runs").display().to_string();
    write_settings_file(
        home.path(),
        &format!(
            "// the dashboard, on an ephemeral port\nlisten \"127.0.0.1:0\"\nruns_dir \"{missing}\"\n"
        ),
    );

    let validated = run_subcommand_args(home.path(), &["validate"]);
    assert_eq!(
        validated.status.code(),
        Some(0),
        "the settings file validates against the typed `[config]`: {}{}",
        String::from_utf8_lossy(&validated.stdout),
        String::from_utf8_lossy(&validated.stderr)
    );

    let daemon = spawn_headless_streaming(home.path(), &[]);
    let port = nth_relay_port(home.path(), 1);
    assert_ne!(
        port, 8771,
        "the relay serves where its file said, not on its default"
    );
    let (status, _, page) = get(port, "/");
    assert_eq!(status, 200, "GET / on the file's address: {page}");

    let mut sse = Sse::admitted(port);
    let (event, stream) = sse.named(BUDGET);
    assert_eq!(event, "stream", "a stream opens with its own id: {stream}");
    assert_eq!(
        stream["log_lines"],
        serde_json::json!(2000),
        "the manifest's `log_lines` default reaches the page as a number: {stream}"
    );
    let (event, welcome) = sse.named(BUDGET);
    assert_eq!(event, "welcome", "…then the daemon's welcome: {welcome}");
    let mut raw = Vec::new();
    let told = sse.collect_frames(BUDGET, &mut raw, |f| f["meta"] == "error");
    assert!(told, "the tab was told its runs_dir is not there: {raw:?}");
    let frames: Vec<serde_json::Value> = raw
        .iter()
        .map(|line| serde_json::from_str(line).expect("a forwarded frame is JSON"))
        .collect();
    assert_eq!(frames[0]["meta"], "snapshot", "the tab is seeded first");
    let names: Vec<&str> = frames[0]["services"]
        .as_array()
        .expect("the snapshot carries a services array")
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names, ["tick", "hello"], "the v2 config's two services");
    let message = frames
        .last()
        .and_then(|f| f["message"].as_str())
        .unwrap_or_default();
    assert!(
        message.contains(&missing) && message.contains(NAME),
        "the refusal quotes the file's runs_dir verbatim: {message}"
    );
    drop(sse);

    let log = wait_for_daemon_log(home.path(), &format!("companion {NAME}: err"), BUDGET);
    assert!(
        log.contains(&format!("companion {NAME}: started")),
        "installing ran the relay with no config line naming it:\n{log}"
    );
    let sentence = log
        .lines()
        .find(|l| l.contains(&format!("companion {NAME}: err")))
        .unwrap_or_else(|| panic!("no runs_dir sentence in the daemon log:\n{log}"));
    assert!(
        sentence.contains(&missing),
        "the sentence names the file's runs_dir: {sentence}"
    );

    // The reload. A changed file restarts the relay, which comes back on a new address with
    // the two ints the file now carries — read as ints, so `max_clients 1` really is a
    // ceiling of one.
    write_settings_file(
        home.path(),
        "listen \"127.0.0.1:0\"\nmax_clients 1\nlog_lines 500\n",
    );
    daemon.signal(libc::SIGHUP);
    let restarted = format!("companion `{NAME}` restarted (settings changed)");
    let log = wait_for_daemon_log(home.path(), &restarted, BUDGET);
    assert!(log.contains(&restarted), "the reload restarted it:\n{log}");
    let port = nth_relay_port(home.path(), 2);

    let mut first = Sse::admitted(port);
    let (event, stream) = first.named(BUDGET);
    assert_eq!(event, "stream", "{stream}");
    assert_eq!(
        stream["log_lines"],
        serde_json::json!(500),
        "the file's new `log_lines` reaches the page: {stream}"
    );
    let (status, body) = refused_stream(port);
    assert_eq!(
        status, 503,
        "`max_clients 1` admits one subscriber and refuses the next: {body}"
    );
    drop(first);

    daemon.signal(libc::SIGTERM);
    let out = daemon.reap(BUDGET);
    assert_eq!(out.status.code(), Some(0), "a clean drain");
    let log = std::fs::read_to_string(daemon_log(home.path())).expect("daemon log");
    assert!(
        log.contains(&format!("companion {NAME}: stopped (eof)")),
        "…and it went on the EOF:\n{log}"
    );
}

#[test]
fn a_v2_settings_file_the_manifest_refuses_never_starts_the_relay() {
    // The typed `[config]` is what afkd checks the file against: a key it does not declare
    // and a value of the wrong type are each a `validate` refusal naming the file, so the
    // relay is never started on either. Ungated: nothing here runs python.
    let home = v2_home();
    let (out, err, code) = install_relay(home.path());
    assert_eq!(code, Some(0), "installing the shipped relay: {out}{err}");

    for (body, needle) in [
        ("lisen \"127.0.0.1:1\"\n", "did you mean \"listen\""),
        ("max_clients \"eight\"\n", "expected int"),
    ] {
        write_settings_file(home.path(), body);
        let refused = run_subcommand_args(home.path(), &["validate"]);
        let report = String::from_utf8_lossy(&refused.stdout).into_owned()
            + &String::from_utf8_lossy(&refused.stderr);
        assert_eq!(
            refused.status.code(),
            Some(1),
            "{body:?} is refused: {report}"
        );
        assert!(
            report.contains(&format!("plugins/{NAME}.afk")) && report.contains(needle),
            "{body:?}: the refusal names the file and says `{needle}`: {report}"
        );
    }
}

/// The shipped manifest's `[[config.setting]]` blocks, in order, each a map of its keys to
/// their raw TOML values — read line-wise, like [`manifest_version`], so no TOML parser.
fn manifest_settings() -> Vec<BTreeMap<String, String>> {
    let manifest =
        std::fs::read_to_string(plugin_root().join("afkd-plugin.toml")).expect("the manifest");
    let mut settings: Vec<BTreeMap<String, String>> = Vec::new();
    let mut inside = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[[config.setting]]";
            if inside {
                settings.push(BTreeMap::new());
            }
        } else if let (true, Some((key, value))) = (inside, line.split_once(" = ")) {
            let block = settings.last_mut().expect("inside a block");
            block.insert(key.to_string(), value.to_string());
        }
    }
    settings
}

/// One `CONSTANT = value` line off the relay program, the value as written.
fn program_constant(name: &str) -> String {
    let program = std::fs::read_to_string(plugin_root().join("web_top")).expect("the program");
    program
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{name} = ")))
        .map(|value| value.trim().to_string())
        .unwrap_or_else(|| panic!("the program declares no {name}"))
}

#[test]
fn the_manifest_is_proto_2_and_its_defaults_are_the_relays_own() {
    // The defaults live in two places on purpose: the manifest, which afkd fills in under a
    // v2 config, and the program, which a v1 block and a direct spawn fall back to. This is
    // what keeps the two one number each.
    let manifest =
        std::fs::read_to_string(plugin_root().join("afkd-plugin.toml")).expect("the manifest");
    assert!(
        manifest.lines().any(|line| line == "proto = 2"),
        "the manifest is proto 2:\n{manifest}"
    );
    assert!(
        manifest.lines().any(|line| line == "shape = \"companion\""),
        "…and a companion:\n{manifest}"
    );
    assert_eq!(
        program_constant("PLUGIN_PROTO"),
        "2",
        "the program answers the `hello` in the manifest's proto"
    );

    let settings = manifest_settings();
    let shape: Vec<(&str, &str)> = settings
        .iter()
        .map(|s| (s["name"].as_str(), s["type"].as_str()))
        .collect();
    assert_eq!(
        shape,
        [
            ("\"listen\"", "\"str\""),
            ("\"runs_dir\"", "\"str\""),
            ("\"max_clients\"", "\"int\""),
            ("\"log_lines\"", "\"int\""),
        ],
        "exactly the four settings, typed"
    );
    assert!(
        settings.iter().all(|s| !s.contains_key("required")),
        "none is required: the relay comes up on an empty file"
    );
    let default = |name: &str| {
        settings
            .iter()
            .find(|s| s["name"] == format!("\"{name}\""))
            .and_then(|s| s.get("default"))
            .cloned()
    };
    assert_eq!(
        default("runs_dir"),
        None,
        "runs_dir has no static default: the relay derives it from the socket it is handed"
    );
    let host = program_constant("DEFAULT_HOST");
    let port = program_constant("DEFAULT_PORT");
    assert_eq!(
        default("listen"),
        Some(format!("\"{}:{port}\"", host.trim_matches('"'))),
        "listen's default is the program's host and port"
    );
    assert_eq!(
        default("max_clients"),
        Some(program_constant("DEFAULT_MAX_CLIENTS"))
    );
    assert_eq!(
        default("log_lines"),
        Some(program_constant("DEFAULT_LOG_LINES"))
    );
}

#[test]
fn a_typed_v2_hello_is_accepted_and_answered_in_proto_2() {
    // What a v2 config hands the relay: every setting typed, the ints as JSON numbers, the
    // defaults already filled in. It is taken as it is and answered in proto 2.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let stub = Stub::spawn_with(serde_json::json!({
        "listen": "127.0.0.1:0",
        "max_clients": 2,
        "log_lines": 2000,
    }));
    stub.expect_hello_reply();
    let port = stub.serving_port();
    let (event, stream) = Sse::admitted(port).named(BUDGET);
    assert_eq!(event, "stream", "{stream}");
    assert_eq!(stream["log_lines"], serde_json::json!(2000), "{stream}");
    assert!(
        stub.stderr().is_empty(),
        "a typed hello is not a fault: {}",
        stub.stderr()
    );
}

// --- the published index ---------------------------------------------------------------

/// The URL afkd's index lists the relay at — the release this repository's workflow cuts
/// onto the fixed `web_top` tag.
///
/// The tag is fixed on purpose: `afk update` re-fetches the source it **recorded** at
/// install time and never re-reads the index, so a moving tag behind one address is what
/// lets an already-installed operator reach the next version at all.
const RELEASE_URL: &str =
    "https://github.com/afkd-sh/afkd-plugins/releases/download/web_top/afkd-web_top.tar.gz";

/// The name the shipped manifest declares — **parsed**, like [`manifest_version`], so the
/// index-key assertion below compares two files rather than one file and a literal.
fn manifest_name() -> String {
    let manifest =
        std::fs::read_to_string(plugin_root().join("afkd-plugin.toml")).expect("the manifest");
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("name = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .expect("the manifest declares a name")
}

/// The index afkd.sh serves at <https://afkd.sh/plugins.json>, as bytes: `public/plugins.json`
/// in the afkd.sh checkout [`site_src`] names, or `None` without one.
fn shipped_index() -> Option<String> {
    let path = site_src()?.join("public/plugins.json");
    let bytes = std::fs::read_to_string(&path);
    Some(bytes.unwrap_or_else(|err| panic!("the index at {}: {err}", path.display())))
}

/// Whether `tar` is on `PATH` — the [`python3_available`] idiom, so a `tar`-less host skips
/// loudly. afkd's own extraction is proved hermetically in its `crates/plugin-host/src/fetch.rs`;
/// `tar` here only *builds* the fixture, the way `.github/workflows/release.yml` builds the
/// real one.
fn tar_available() -> bool {
    Command::new("tar")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Copy `src` onto `dst` recursively. `std::fs::copy` carries the source's mode on Unix, so
/// `web_top`'s executable bit rides into the archive exactly as the workflow's `cp -a` does.
fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("mk dst");
    for entry in std::fs::read_dir(src).expect("read src") {
        let entry = entry.expect("a directory entry");
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to);
        } else {
            std::fs::copy(&from, &to).expect("copy");
        }
    }
}

/// Pack the **shipped** release the way `.github/workflows/release.yml` does: what
/// `tools/pack-release` stages, under one top-level `afkd-web_top/` directory and nothing
/// else, mode bits carried.
///
/// `version` rewrites the packed manifest's version line, which is how the update leg gets
/// a genuinely newer artifact at the same address without a second server.
fn pack_release(at: &Path, version: Option<&str>) -> Vec<u8> {
    let staged = at.join(format!("pack-{}", version.unwrap_or("shipped")));
    let wrapper = staged_release(&staged);
    if let Some(version) = version {
        let manifest = wrapper.join("afkd-plugin.toml");
        let bumped = std::fs::read_to_string(&manifest)
            .expect("the packed manifest")
            .replace(
                &format!("version = \"{}\"", manifest_version()),
                &format!("version = \"{version}\""),
            );
        std::fs::write(&manifest, bumped).expect("bump the packed manifest");
    }
    let packed = Command::new("tar")
        .current_dir(&staged)
        .args(["czf", "afkd-web_top.tar.gz", "afkd-web_top"])
        .status()
        .expect("run tar");
    assert!(packed.success(), "tar refused to pack the shipped tree");
    std::fs::read(staged.join("afkd-web_top.tar.gz")).expect("read the archive")
}

/// Every file the page at `/` loads off the relay on `port`: the stylesheet and module
/// `page` names, then each `from "./x.mjs"` of every module served, followed until nothing
/// new is named. Each must answer 200 under its own content type, so a file missing from the
/// install fails the walk.
fn page_closure(port: u16, page: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for attr in ["href=\"/", "src=\"/"] {
        for piece in page.split(attr).skip(1) {
            let leaf = piece.split('"').next().unwrap_or_default();
            if leaf.ends_with(".css") || leaf.ends_with(".mjs") {
                found.push(format!("/{leaf}"));
            }
        }
    }
    let mut next = 0;
    while next < found.len() {
        let path = found[next].clone();
        next += 1;
        let (status, head, body) = get(port, &path);
        assert_eq!(status, 200, "GET {path} off the installed relay: {body}");
        let kind = match path.ends_with(".css") {
            true => "text/css",
            false => "text/javascript",
        };
        assert!(
            head.contains(kind),
            "GET {path} is served as {kind}: {head}"
        );
        for piece in body.split("from \"./").skip(1) {
            let path = format!("/{}", piece.split('"').next().unwrap_or_default());
            if !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// A loopback server that keeps answering `/<leaf>` with **whatever bytes it holds now**,
/// counting every request that reaches it.
///
/// `common::IndexServer`'s byte twin, and the reason a one-shot server cannot stand in:
/// this suite installs and then *updates* through one address, which is two
/// fetches, and the update leg's whole claim is that the second one finds a newer artifact
/// at the **same** URL. Stopped by its own [`Drop`], so no thread outlives the test.
struct TarballServer {
    /// The URL an index entry points at.
    url: String,
    /// The port, so [`Drop`] can wake the accept.
    port: u16,
    /// The body served next — swapped by [`TarballServer::publish`].
    body: Arc<Mutex<Vec<u8>>>,
    /// Requests that reached the listener.
    hits: Arc<AtomicUsize>,
    /// Set by [`Drop`] before the wake-up connection.
    stop: Arc<AtomicBool>,
    /// The accept loop.
    server: Option<std::thread::JoinHandle<()>>,
}

impl TarballServer {
    /// Replace the artifact this address serves — the forge moving the fixed tag.
    fn publish(&self, body: Vec<u8>) {
        *self.body.lock().expect("the served body") = body;
    }

    /// How many requests have arrived so far.
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for TarballServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // `accept` blocks, so the flag alone would never be read. One connection wakes it.
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// Serve `body` as `/<leaf>` on loopback, as the forge serves a release asset.
fn serve_tarball(leaf: &str, body: Vec<u8>) -> TarballServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let body = Arc::new(Mutex::new(body));
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (payload, counter, flag) = (Arc::clone(&body), Arc::clone(&hits), Arc::clone(&stop));
    let server = std::thread::spawn(move || {
        while let Ok((mut socket, _)) = listener.accept() {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            counter.fetch_add(1, Ordering::SeqCst);
            let mut request = [0u8; 2048];
            let _ = socket.read(&mut request);
            let served = payload.lock().expect("the served body").clone();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                served.len()
            );
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(&served);
            let _ = socket.flush();
        }
    });
    TarballServer {
        url: format!("http://127.0.0.1:{port}/{leaf}"),
        port,
        body,
        hits,
        stop,
        server: Some(server),
    }
}

/// The index body listing the relay at `url` — the shipped file's shape with the address
/// swapped for a loopback one.
fn index_listing(url: &str) -> String {
    format!("{{\"index\": 1, \"plugins\": {{\"{NAME}\": {{\"source\": \"{url}\"}}}}}}")
}

#[test]
fn the_published_index_entry_matches_the_shipped_plugin() {
    // afkd never cross-checks an index key against the manifest it fetches, so a key that
    // drifts from the declared name installs under one spelling and lists under another —
    // a fault an operator discovers and no parse catches. Caught here instead, over the two
    // files that would drift: the index afkd.sh serves and the manifest this repository ships.
    let Some(shipped) = shipped_index() else {
        eprintln!("SKIP: AFKD_SITE_SRC names no afkd.sh checkout, and the index is the site's");
        return;
    };
    let index: serde_json::Value =
        serde_json::from_str(&shipped).expect("the shipped index is JSON");
    let plugins = index["plugins"]
        .as_object()
        .expect("the index has a `plugins` object");

    let key = plugins
        .keys()
        .find(|key| key.as_str() == NAME)
        .unwrap_or_else(|| panic!("the shipped index does not list {NAME}: {plugins:?}"));
    assert_eq!(
        key.as_str(),
        manifest_name(),
        "the index key and the manifest's declared name have drifted apart"
    );
    assert_eq!(
        plugins[NAME]["source"].as_str(),
        Some(RELEASE_URL),
        "the entry does not point at this repository's release asset"
    );
    // The `.tar.gz` suffix is not decoration: `PluginSource::classify` routes on it, and a
    // release URL without it would be taken for a git remote and cloned.
    assert!(
        RELEASE_URL.ends_with(".tar.gz"),
        "the release URL is not classified as a tarball"
    );
}

#[test]
fn installs_by_name_through_the_published_index_and_updates_from_the_same_url() {
    // The publishing claim end to end, with nothing of this repo reachable but the two
    // things a stranger's host can reach: an index, and a tarball at the address it names.
    //
    // The fixture is the **actual shipped release** — the relay and its page, a 179 KB
    // `layout.mjs` among the modules, a `@scope/leaf` name whose `@` is in every archived
    // path, and a program with a shebang and an executable bit. That is the adversarial
    // input for a tarball round-trip; a two-file placeholder would prove none of it.
    if !tar_available() {
        eprintln!("SKIP: tar is not on PATH");
        return;
    }
    let dir = v2_home_with(&SERVICES);
    let packing = TempDir::new().expect("a packing dir");
    let tarball = serve_tarball("afkd-web_top.tar.gz", pack_release(packing.path(), None));
    let index = serve_index(&index_listing(&tarball.url));
    let pointed = [("AFKD_PLUGIN_INDEX_URL", index.url.as_str())];

    let out = run_subcommand_args_with_env(dir.path(), &["install", NAME], &pointed);
    let report = String::from_utf8_lossy(&out.stdout).into_owned();
    let fault = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{report}{fault}");

    let version = manifest_version();
    assert!(
        report.contains(&format!("Installed {NAME} {version} (companion)")),
        "the report names the scoped spelling, the version and the shape: {report}"
    );
    assert_eq!(
        index.hits(),
        1,
        "a bare name resolves through the index once"
    );
    assert_eq!(tarball.hits(), 1, "…and fetches the asset it named");

    // Exactly the archive's contents are placed, under the scope, with its own wrapper
    // stepped through rather than planted — and the program still executable, since there
    // is no build step and what is placed is what the daemon runs.
    let placed = plugins_root(dir.path()).join("@afkd").join("web_top");
    assert_eq!(
        tree_of(&placed),
        RELEASE_TREE,
        "the install placed exactly the archive's contents"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("stat the program")
            .permissions()
            .mode()
    };
    assert_eq!(
        mode(&placed.join("web_top")) & 0o111,
        0o111,
        "the executable bit survives the tarball round-trip"
    );

    let listed = |args: &[&str]| -> Vec<String> {
        let out = run_subcommand_args_with_env(dir.path(), args, &pointed);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|line| line.split_whitespace().next() == Some(NAME))
            .map(|line| line.split_whitespace().map(str::to_string).collect())
            .unwrap_or_else(|| panic!("`afkd {args:?}` never listed {NAME}"))
    };
    let row = listed(&["plugins"]);
    assert_eq!(row.get(1).map(String::as_str), Some(version.as_str()));
    assert_eq!(row.get(2).map(String::as_str), Some("companion"));
    assert_eq!(
        row.last().map(String::as_str),
        Some(tarball.url.as_str()),
        "the recorded source is the URL the index gave, verbatim: {row:?}"
    );
    // …and in the placed manifest's own bytes, which is what `update` re-resolves later.
    // Read directly rather than only through the column, since the column is a rendering
    // of it and the two could not both be wrong in the same direction by accident.
    let recorded = std::fs::read_to_string(placed.join("afkd-plugin.toml")).expect("the manifest");
    assert!(
        recorded.contains(&format!("source = \"{}\"", tarball.url)),
        "the placed manifest does not record the fetched URL verbatim:\n{recorded}"
    );

    // The forge moves the fixed tag onto a newer release. `update` must find it at the
    // address it recorded — and must not go back to the index to do so, which is the whole
    // reason the tag is fixed rather than versioned.
    let newer = next_minor(&version);
    tarball.publish(pack_release(packing.path(), Some(&newer)));
    let out = run_subcommand_args_with_env(dir.path(), &["update", NAME], &pointed);
    let report = String::from_utf8_lossy(&out.stdout).into_owned();
    let fault = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{report}{fault}");

    let row = listed(&["plugins"]);
    assert_eq!(
        row.get(1).map(String::as_str),
        Some(newer.as_str()),
        "the update picked up the newer release at the same URL: {row:?}"
    );
    assert_eq!(
        row.last().map(String::as_str),
        Some(tarball.url.as_str()),
        "…and the recorded source is unchanged: {row:?}"
    );
    assert_eq!(
        index.hits(),
        1,
        "`update` re-read the index; it must re-fetch the source it recorded"
    );
    assert_eq!(tarball.hits(), 2, "…which is one more fetch of that URL");
    assert_eq!(
        mode(&placed.join("web_top")) & 0o111,
        0o111,
        "the executable bit survives the update too"
    );
}

#[test]
fn the_daemon_runs_the_relay_and_the_stream_climbs() {
    // AC2. The block says `listen "127.0.0.1:0"`, so the port the relay answers on is one it could only
    // have got by reading its own settings. The page comes up, the stream opens with this
    // subscriber's own id and the daemon's welcome, the first forwarded frame is the
    // snapshot — and the count **rises** with nothing fired, because the daemon's
    // once-a-second `host_load` is on the wire. No browser runs in this suite, so the
    // page's own "connected + count" is guarded at its source: the module the page loads is
    // the oracle for what a browser would do with those events.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (daemon, dir, port) = daemon_serving(&SERVICES, "listen \"127.0.0.1:0\"\n");

    let (status, head, page) = get(port, "/");
    assert_eq!(status, 200, "GET /: {page}");
    assert!(
        head.contains("Content-Type: text/html"),
        "the page is served as HTML: {head}"
    );
    assert!(
        page.starts_with("<!doctype html>") && page.contains(r#"src="/top.mjs""#),
        "the page is one self-contained document loading the module beside it: {page}"
    );
    assert!(
        !page.contains("http://") && !page.contains("https://"),
        "no CDN, no bundler: the page fetches nothing off the host"
    );

    let (status, head, module) = get(port, "/top.mjs");
    assert_eq!(status, 200, "GET /top.mjs: {module}");
    assert!(
        head.contains("Content-Type: text/javascript"),
        "a module is served as javascript or the browser refuses it: {head}"
    );
    assert!(
        module.contains(r#"new EventSource("/stream")"#),
        "the module opens the stream this relay serves: {module}"
    );
    for event in ["stream", "welcome", "refused", "closed", "bye"] {
        assert!(
            module.contains(&format!(r#"addEventListener("{event}""#)),
            "the module listens for the `{event}` event the relay deals"
        );
    }
    // The page still loads from the slim install: everything `index.html` names, and every
    // module `top.mjs` imports, transitively, answers 200 off the installed relay.
    let loaded = page_closure(port, &page);
    assert!(
        loaded.iter().filter(|path| path.ends_with(".mjs")).count() >= 7,
        "the walk reached every module the page loads: {loaded:?}"
    );

    // The live half.
    let mut sse = Sse::admitted(port);
    sse.handshake();
    let snapshot = sse.frame(BUDGET);
    assert_eq!(
        snapshot["meta"], "snapshot",
        "the first forwarded frame is the attach snapshot: {snapshot:#}"
    );
    let names: Vec<&str> = snapshot["services"]
        .as_array()
        .expect("the snapshot carries a services array")
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(
        names.contains(&BUSY) && names.contains(&"never"),
        "…verbatim, wide glyphs and namespace intact: {names:?}"
    );

    // A count that rises, with nothing fired.
    for nth in 1..=2 {
        let frame = sse.frame(BUDGET);
        assert!(
            frame["type"].is_string(),
            "frame {nth} after the snapshot is a wire frame: {frame:#}"
        );
    }

    daemon.signal(libc::SIGTERM);
    let out = daemon.reap(BUDGET);
    assert_eq!(out.status.code(), Some(0), "a clean drain");
    let log = std::fs::read_to_string(daemon_log(dir.path())).expect("daemon log");
    assert!(
        log.contains(&format!("companion {NAME}: started")),
        "the daemon ran the companion:\n{log}"
    );
    assert!(
        !log.contains(&format!("companion {NAME}: err")),
        "the relay wrote nothing to stderr for the whole run:\n{log}"
    );
    assert!(
        log.contains(&format!("companion {NAME}: stopped (eof)")),
        "…and it went on the EOF, not on the grace expiring:\n{log}"
    );
}

#[test]
fn two_subscribers_each_get_their_own_snapshot_and_the_third_is_refused() {
    // AC3, which is the whole reason this relay holds no model: a second browser is a
    // second **attach**, so it gets its own `meta.snapshot` rather than joining tab one
    // mid-stream. The ceiling is real, it says so in a sentence, and it is released when a
    // subscriber goes — the relay learns that on its next write, which against a live
    // daemon is within the second.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (_daemon, _dir, port) =
        daemon_serving(&SERVICES, "listen \"127.0.0.1:0\"\nmax_clients 2\n");

    let mut first = Sse::admitted(port);
    let id_first = first.handshake();
    assert_eq!(
        first.frame(BUDGET)["meta"],
        "snapshot",
        "the first subscriber is seeded"
    );

    let mut second = Sse::admitted(port);
    let id_second = second.handshake();
    assert_eq!(
        second.frame(BUDGET)["meta"],
        "snapshot",
        "…and so is the second, on its own attach rather than tab one's mid-stream"
    );
    assert_ne!(
        id_first, id_second,
        "two subscribers are two attaches, so they are two ids"
    );

    let (status, body) = refused_stream(port);
    assert_eq!(status, 503, "the third is past the ceiling: {body}");
    assert!(
        body.contains("max_clients") && body.lines().count() == 1,
        "…and it is told so in one sentence naming the setting: {body:?}"
    );

    // The slot comes back when a subscriber goes.
    drop(first);
    let deadline = Instant::now() + BUDGET;
    let mut admitted = loop {
        let (sse, _) = Sse::open(port);
        if sse.status == 200 {
            break sse;
        }
        assert!(
            Instant::now() < deadline,
            "the slot the closed subscriber held was never released"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let id_third = admitted.handshake();
    assert!(
        id_third != id_first && id_third != id_second,
        "the freed slot is a fresh attach, not the dead one's: {id_third}"
    );
    assert_eq!(
        admitted.frame(BUDGET)["meta"],
        "snapshot",
        "…seeded like every other"
    );
}

#[test]
fn a_fire_from_one_tab_arrives_on_every_stream() {
    // AC4. The daemon fans each engine event out to every attached client, so a command
    // posted onto **one** subscriber's attach is seen by both — which is what makes the
    // per-subscriber design safe rather than isolating. Two negatives ride along, because
    // they are claims about what does **not** reach the socket: a verb outside the control
    // wire's vocabulary, and a stream id that names no attach.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&SERVICES, "listen \"127.0.0.1:0\"\n");

    let mut one = Sse::admitted(port);
    let id_one = one.handshake();
    one.frame(BUDGET);
    let mut two = Sse::admitted(port);
    two.handshake();
    two.frame(BUDGET);

    // Neither of these may reach the wire, so both are posted **before** the real fire: the
    // service they name has a file on disk that must still be absent afterwards.
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id_one, "command": "detonate", "service": "never"}),
    );
    assert_eq!(status, 400, "a verb the wire has no command for: {body}");
    assert!(
        body.contains("detonate") && body.contains("restart"),
        "…named, alongside the vocabulary it is not in: {body}"
    );
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": "0123456789abcdef", "command": "run", "service": "never"}),
    );
    assert_eq!(status, 404, "a stream id that names no attach: {body}");
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id_one, "command": "run"}),
    );
    assert_eq!(status, 400, "a service verb with no service: {body}");

    // …and the one that must.
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id_one, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command: {body}");

    for (label, sse) in [("the posting tab", &mut one), ("the other tab", &mut two)] {
        let started = sse.frame_matching(BUDGET, |f| f["event"] == "run_started");
        assert_eq!(
            started["service"], BUSY,
            "{label} sees the fire, wide glyphs and namespace intact: {started:#}"
        );
    }

    // The fire really ran, and the negative control really did not.
    let deadline = Instant::now() + BUDGET;
    while !dir.path().join("fired.txt").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        dir.path().join("fired.txt").exists(),
        "the fire the page posted reached the engine and ran"
    );
    assert!(
        !dir.path().join("never.txt").exists(),
        "a refused command wrote nothing to the socket: `never` ran"
    );
}

#[test]
fn the_lane_verb_is_composed_exactly_and_its_capacity_is_a_wire_u32() {
    // The lane verb, against the stub: the one oracle that reads the exact frame the relay
    // writes. `Command::QueueCapacity` keeps its pre-rename wire spelling, `queue_parallelism`
    // with a `parallelism` field, and its capacity is a `u32`. So a body the daemon could not
    // decode, or one carrying a field of its own, must never reach the socket. Every refused
    // body is posted **before** any accepted one, so the first frame the stub reads proves
    // that none of them got through.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let stub = Stub::spawn_with(serde_json::json!({"listen": "127.0.0.1:0"}));
    stub.expect_hello_reply();
    let port = stub.serving_port();
    let mut sse = Sse::admitted(port);
    let (event, payload) = sse.named(BUDGET);
    assert_eq!(event, "stream", "the id comes first: {payload}");
    let id = payload["id"].as_str().expect("the stream id").to_string();
    let mut wire = stub.handshake(serde_json::json!({
        "afkd": "welcome", "proto": 1, "daemon": "0.0.0-stub", "auth": "none"
    }));
    assert_eq!(sse.named(BUDGET).0, "welcome");

    let lane =
        |fields: &str| format!(r#"{{"stream":"{id}","command":"queue_parallelism"{fields}}}"#);
    // Each refusal names its problem: the missing lane, or the capacity it was handed. Python's
    // `repr` spells the value back, so `true` reads `True` and `2.0` stays a float.
    for (fields, named) in [
        (r#","parallelism":3"#, "needs a queue"),
        (r#","queue":"","parallelism":3"#, "needs a queue"),
        (r#","queue":5,"parallelism":3"#, "needs a queue"),
        (r#","queue":"ops.heavy""#, "not None"),
        (r#","queue":"ops.heavy","parallelism":null"#, "not None"),
        (r#","queue":"ops.heavy","parallelism":true"#, "not True"),
        (r#","queue":"ops.heavy","parallelism":2.0"#, "not 2.0"),
        (r#","queue":"ops.heavy","parallelism":1e2"#, "not 100.0"),
        (r#","queue":"ops.heavy","parallelism":"3""#, "not '3'"),
        (r#","queue":"ops.heavy","parallelism":-1"#, "not -1"),
        (
            r#","queue":"ops.heavy","parallelism":4294967296"#,
            "not 4294967296",
        ),
    ] {
        let (status, body) = post_body(port, &lane(fields));
        assert_eq!(status, 400, "{fields} is refused: {body}");
        assert!(
            body.contains("queue_parallelism") && body.contains(named),
            "…with a sentence naming `{named}`: {body}"
        );
        if named != "needs a queue" {
            assert!(
                body.contains("from 0 to 4294967295"),
                "…and the wire's range: {body}"
            );
        }
    }

    // The accepted body: a packaged, wide-glyph lane, and two fields of the client's own that
    // must not ride along. The frame is the one `proto.rs` pins as afkd top's, as a value.
    let (status, body) = post_body(
        port,
        &lane(r#","queue":"ops.媒体-gpu","parallelism":3,"service":"smuggled","extra":1"#),
    );
    assert_eq!(status, 200, "POST /command: {body}");
    let frame = wire.recv();
    assert_eq!(
        frame,
        serde_json::json!({
            "type": "command", "command": "queue_parallelism",
            "queue": "ops.媒体-gpu", "parallelism": 3
        }),
        "the relay composes the lane frame, and nothing a client added reaches the wire"
    );
    if let Some(afkd) = afkd_src() {
        let proto =
            std::fs::read_to_string(afkd.join("crates/wire/src/proto.rs")).expect("read proto.rs");
        // The pin is a `format!` template over the test's own `lane`, so its braces are
        // doubled and the queue is that binding — the last one spelled before the pin.
        let template = r#"{{"type":"command","command":"queue_parallelism""#;
        let at = proto
            .find(template)
            .expect("proto.rs still pins the queue_parallelism command line");
        let literal = proto[at..]
            .split_once("\"#")
            .map(|(line, _)| line)
            .expect("the pin is a raw string");
        let lane = proto[..at]
            .rsplit_once("let lane = \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(lane, _)| lane)
            .expect("proto.rs binds the lane its pin names");
        let line = literal
            .replace("{{", "{")
            .replace("}}", "}")
            .replace("{lane}", lane);
        let pinned: serde_json::Value = serde_json::from_str(&line).expect("the pin is JSON");
        assert_eq!(
            frame, pinned,
            "the relay's frame is the wire line afkd top sends"
        );
    } else {
        eprintln!("AFKD_SRC names no afkd checkout: the frame is not held to proto.rs's pin");
    }
    // The two ends of the range pass through unclamped: the daemon owns the bound of 32.
    for capacity in [0_u64, 4_294_967_295] {
        let (status, body) = post_body(
            port,
            &lane(&format!(r#","queue":"ops.heavy","parallelism":{capacity}"#)),
        );
        assert_eq!(status, 200, "{capacity} is a wire u32: {body}");
        assert_eq!(
            wire.recv(),
            serde_json::json!({
                "type": "command", "command": "queue_parallelism",
                "queue": "ops.heavy", "parallelism": capacity
            }),
        );
    }

    // A verb outside the vocabulary is still refused, and the sentence lists the lane verb with
    // the rest.
    let (status, body) = post_body(
        port,
        &format!(
            r#"{{"stream":"{id}","command":"queue_capacity","queue":"ops.heavy","parallelism":3}}"#
        ),
    );
    assert_eq!(status, 400, "an unknown verb: {body}");
    assert!(
        body.contains("queue_capacity")
            && body.contains("queue_parallelism")
            && body.contains("restart"),
        "…named beside the whole vocabulary: {body}"
    );
}

#[test]
fn killing_the_daemon_ends_every_stream_and_a_restart_reconnects() {
    // AC6. A daemon that dies takes its companion's stdin with it, which is the relay's
    // stop signal: every open stream ends and the port is freed. The port is **fixed**
    // here, so the second daemon serves the same address the first did — which is also the
    // guard that the orphaned relay really exited, because a lingering one would hold the
    // port and redden the restart.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let port = free_loopback_port();
    let dir = relay_home(&SERVICES, &format!("listen \"127.0.0.1:{port}\"\n"));

    let first = spawn_headless_streaming(dir.path(), &[]);
    assert_eq!(
        relay_port(dir.path()),
        port,
        "the relay bound the port its block named"
    );
    let mut sse = Sse::admitted(port);
    sse.handshake();
    assert_eq!(sse.frame(BUDGET)["meta"], "snapshot", "the stream is live");

    first.signal(libc::SIGKILL);
    let _ = first.reap(BUDGET);
    assert!(
        sse.ends_within(BUDGET),
        "an open stream outlived the daemon that fed it"
    );
    let deadline = Instant::now() + BUDGET;
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(
            Instant::now() < deadline,
            "something is still accepting on 127.0.0.1:{port}; the relay outlived its daemon"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The crash released the run lock, so a second daemon comes up over the same home and
    // starts its own relay on the same address. Nothing reconnects by itself: the daemon
    // restarting the relay and the page reopening its stream are the two moving parts.
    std::fs::remove_file(daemon_log(dir.path())).expect("clear the daemon log");
    let second = spawn_headless_streaming(dir.path(), &[]);
    assert_eq!(
        relay_port(dir.path()),
        port,
        "the second daemon's relay took the same address"
    );
    let mut reopened = Sse::admitted(port);
    reopened.handshake();
    assert_eq!(
        reopened.frame(BUDGET)["meta"],
        "snapshot",
        "a reopened stream is seeded like any other"
    );
    second.signal(libc::SIGTERM);
    let _ = second.reap(BUDGET);
}

#[test]
fn the_static_allowlist_serves_three_extensions_and_nothing_else() {
    // Not an acceptance criterion, and it needs its own oracle anyway: this process runs
    // unconfined with the daemon's privileges, so what a browser can read out of its
    // directory is a security-shaped claim. The allowlist is by extension **and** by
    // segment — a nested path, a traversal, a percent-encoded traversal, the manifest, the
    // README and the program itself are each a 404 with a sentence.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&SERVICES, "listen \"127.0.0.1:0\"\n");

    // A file with an **allowlisted extension** outside the plugin directory, placed where
    // a traversal would really reach it: the tree is installed at
    // `<home>/.config/afkd/plugins/@afkd/web_top`, so five `..` land on `<home>`. Without
    // it the traversals below are refused by the extension check alone and the
    // one-segment rule is never exercised.
    const SECRET: &str = "<!doctype html>the operator's own files";
    std::fs::write(dir.path().join("secret.html"), SECRET).expect("plant the file");

    for (path, kind) in [
        ("/", "text/html"),
        ("/index.html", "text/html"),
        ("/top.mjs", "text/javascript"),
        ("/fold.mjs", "text/javascript"),
        ("/keymap.mjs", "text/javascript"),
        ("/layout.mjs", "text/javascript"),
        ("/session.mjs", "text/javascript"),
        ("/input.mjs", "text/javascript"),
        ("/paint.mjs", "text/javascript"),
        ("/dashboard.css", "text/css"),
    ] {
        let (status, head, body) = get(port, path);
        assert_eq!(status, 200, "GET {path}: {body}");
        assert!(
            head.contains(kind),
            "GET {path} is served as {kind}: {head}"
        );
    }

    // A name past `NAME_MAX`, built rather than spelled: it reaches `open()` like any other
    // miss and has to come back reading the same.
    let too_long = format!("/{}.html", "a".repeat(5000));

    for path in [
        "/README.md",
        "/afkd-plugin.toml",
        "/web_top",
        "/sub/dir.mjs",
        "/../../etc/passwd",
        "/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        "/../../../../../secret.html",
        "/%2e%2e%2f%2e%2e%2f%2e%2e%2f%2e%2e%2f%2e%2e%2fsecret.html",
        "/.hidden.html",
        "/absent.html",
        // The three shapes that are refused by what `open()` would *raise*, not by what it
        // would find. An embedded NUL raises `ValueError`, which no `except OSError` catches:
        // unguarded it answers nothing at all and writes a traceback to the stderr the daemon
        // copies into its log — so it passes every check above (one segment, no leading dot,
        // an allowlisted extension) and has to be refused by name.
        "/%00.html",
        "/index%00.html",
        // A malformed escape `unquote` leaves standing, and a name no filesystem will take.
        "/%zz.html",
        too_long.as_str(),
    ] {
        let (status, _, body) = get(port, path);
        assert_eq!(status, 404, "GET {path} must not be served: {body}");
        assert_eq!(
            body.lines().count(),
            1,
            "…and the refusal is one sentence: {body:?}"
        );
        assert!(!body.contains("Traceback"), "…never a traceback: {body}");
    }
    // The negative control for the whole leg: a traversal must not merely 404, it must not
    // have read anything either — and the file it aimed at is one this test knows is there,
    // with an extension the allowlist does admit, so only the one-segment rule stands
    // between the two.
    for path in [
        "/../../../../../secret.html",
        "/%2e%2e%2f%2e%2e%2f%2e%2e%2f%2e%2e%2f%2e%2e%2fsecret.html",
    ] {
        let (_, _, body) = get(port, path);
        assert!(
            !body.contains("the operator's own files"),
            "GET {path} served a file outside the plugin directory: {body}"
        );
    }
    // The other half of every refusal above: the browser is told, and the **operator** is
    // not. The relay's stderr is the daemon's log, so an unhandled exception on this route
    // is a traceback any client that can reach the port can pump into it at will.
    let log = wait_for_daemon_log(
        dir.path(),
        &format!("companion {NAME}: err"),
        Duration::from_secs(2),
    );
    assert!(
        !log.contains(&format!("companion {NAME}: err")),
        "a refused path wrote to the relay's stderr:\n{log}"
    );
}

#[test]
fn a_bad_setting_is_one_sentence_and_exit_one() {
    // AC5, widened past `listen` because the card asks for every setting to be range-checked.
    // A start failure has to be a **sentence and an exit**, never a traceback and never a
    // companion that came up wrong: the daemon's ladder parks a plugin that keeps failing,
    // and the operator's only view of why is the line this writes. The stub is the oracle
    // because a real daemon refuses these at `validate` and never spawns the child.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    for (settings, key) in [
        (serde_json::json!({"listen": "127.0.0.1:eight"}), "listen"),
        (serde_json::json!({"listen": "127.0.0.1:70000"}), "listen"),
        (serde_json::json!({"listen": ":8771"}), "listen"),
        (serde_json::json!({"listen": true}), "listen"),
        (serde_json::json!({"max_clients": "0"}), "max_clients"),
        (serde_json::json!({"max_clients": "65"}), "max_clients"),
        (serde_json::json!({"listen": ""}), "listen"),
        (serde_json::json!({"runs_dir": "runs"}), "runs_dir"),
        (serde_json::json!({"log_lines": "0"}), "log_lines"),
        (serde_json::json!({"log_lines": "100001"}), "log_lines"),
        (serde_json::json!({"log_lines": "lots"}), "log_lines"),
        // The same bounds over a v2 config's **typed** values: afkd has checked each is an
        // int and hands it over as a JSON number, but the range is the program's own. A JSON
        // `true` is not an int, even though python would count it as one.
        (serde_json::json!({"max_clients": 0}), "max_clients"),
        (serde_json::json!({"max_clients": 65}), "max_clients"),
        (serde_json::json!({"max_clients": true}), "max_clients"),
        (serde_json::json!({"log_lines": 100001}), "log_lines"),
    ] {
        let mut stub = Stub::spawn_with(settings.clone());
        assert_eq!(
            stub.exit_code(BUDGET),
            1,
            "{settings} must be a start failure:\n{}",
            stub.stderr()
        );
        let stderr = stub.stderr();
        assert_eq!(
            stderr.lines().count(),
            1,
            "{settings} is **one** sentence: {stderr:?}"
        );
        assert!(
            stderr.contains(&format!("`{key}`")) && !stderr.contains("Traceback"),
            "{settings} names the key and is not a traceback: {stderr}"
        );
        assert!(
            stub.stdout_line(Duration::from_millis(200)).is_none(),
            "{settings} must not answer the `hello` ok; the daemon has to see a start failure"
        );
    }

    // …and the two ways the `hello` itself can be wrong, before a setting is even read.
    let mut junk = Stub::spawn(|_| "this is not json".to_string());
    assert_eq!(junk.exit_code(BUDGET), 1, "{}", junk.stderr());
    assert!(
        junk.stderr().contains("not JSON") && !junk.stderr().contains("Traceback"),
        "a malformed hello is a sentence: {}",
        junk.stderr()
    );
    // A skew either way names both versions — the future one, and the proto 1 an afkd that
    // predates manifest v2 would still send.
    for proto in [9, 1] {
        let mut skewed = Stub::spawn(|socket| {
            serde_json::json!({"call": "hello", "proto": proto, "name": NAME, "socket": socket})
                .to_string()
        });
        assert_eq!(skewed.exit_code(BUDGET), 1, "{}", skewed.stderr());
        let stderr = skewed.stderr();
        assert!(
            stderr.contains("skew")
                && stderr.contains("v2")
                && stderr.contains(&format!("v{proto}")),
            "a plugin-protocol skew names both versions: {stderr}"
        );
    }
}

#[test]
fn a_rejected_handshake_and_an_over_cap_line_each_end_one_stream() {
    // Two things a conforming daemon cannot show, so the stub is the only honest oracle:
    // it never rejects a correct hello, and it never writes a line past the 64 KiB cap both
    // ends hold. Both are per-**subscriber** faults — they end that one stream with its own
    // named event and leave the relay serving, which is the posture a relay with no model
    // can afford and a folding client cannot.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }

    // (a) A refusal crosses verbatim and closes the stream.
    let refusal = "this endpoint is password-gated and your hello carried none";
    let stub = Stub::spawn_with(serde_json::json!({"listen": "127.0.0.1:0"}));
    stub.expect_hello_reply();
    let port = stub.serving_port();
    let mut sse = Sse::admitted(port);
    let (event, payload) = sse.named(BUDGET);
    assert_eq!(event, "stream", "the id comes first: {payload}");
    let _wire = stub.handshake(serde_json::json!({
        "afkd": "reject", "proto": 1, "message": refusal
    }));
    let (event, payload) = sse.named(BUDGET);
    assert_eq!(
        event, "refused",
        "a rejected attach is named as one: {payload}"
    );
    assert_eq!(
        payload["message"], refusal,
        "the daemon's own sentence crosses verbatim: {payload}"
    );
    assert!(
        sse.ends_within(BUDGET),
        "a refused stream is closed, not left half-open"
    );

    // (b) A line past the cap ends that stream with `error` — and is **not** forwarded, no
    //     matter how the bytes were chunked on the way in. The terminator arrives in the
    //     same write as the body here on purpose: a cap judged per `recv` rather than per
    //     line lets exactly this through.
    let stub = Stub::spawn_with(serde_json::json!({"listen": "127.0.0.1:0"}));
    stub.expect_hello_reply();
    let port = stub.serving_port();
    let mut sse = Sse::admitted(port);
    sse.named(BUDGET);
    let mut wire = stub.handshake(serde_json::json!({
        "afkd": "welcome", "proto": 1, "daemon": "0.0.0-stub", "auth": "none"
    }));
    let (event, _) = sse.named(BUDGET);
    assert_eq!(event, "welcome");
    let huge = format!(
        r#"{{"type":"log","service":"{BUSY}","stream":"stdout","line":"{}"}}"#,
        "ラ".repeat(30_000)
    );
    assert!(huge.len() > 64 * 1024, "the fixture is really over the cap");
    wire.send_raw(&huge);
    let (event, payload) = sse.named(BUDGET);
    assert_eq!(
        event, "error",
        "an over-cap line is named as one: {payload}"
    );
    assert!(
        payload["message"]
            .as_str()
            .is_some_and(|m| m.contains("65536")),
        "…quoting the cap it broke: {payload}"
    );
    assert!(
        sse.ends_within(BUDGET),
        "…and that one stream ends rather than resyncing mid-frame"
    );
    assert!(
        stub.stderr().is_empty(),
        "nothing goes to stderr: the browser is the party that needs telling, and a \
         daemon-log line per over-cap frame would be the wrong place: {}",
        stub.stderr()
    );
}

#[test]
fn a_late_attach_is_served_the_finished_run_off_disk_before_any_live_frame() {
    // The card's first and second criteria, against a **real** daemon and its own disk.
    //
    // The daemon serves its history burst only to a TCP client, and a companion is handed the
    // local socket — so without the relay's own read a tab opened after a fire would show two
    // empty panes. This leg fires, waits for the run to finish, opens a **second** subscriber,
    // and asserts its stream carries that run's tree and its `run.log` tail.
    //
    // The ordering half is what a burst injected in the wrong place would fail: the service is
    // fired a second time **immediately** after the attach and before a single frame is
    // drained (but the snapshot, read first so it is the first run's rest), so live frames are
    // genuinely racing the disk read, which follows the snapshot. Every backfilled frame must
    // still sit after the `meta.snapshot` and before that fire's first `trace` — and that
    // `trace` is asserted present, so neither half can pass on an empty stream.
    //
    // The racing fire is also what must **not** be served: the relay reads the disk after it
    // forwards the snapshot, so the second fire's run dir may already hold a trace and a
    // `run.log` cut mid-write. For a snapshot that has the service at rest the relay leaves
    // such a run to the live stream, so the burst is whole runs, every opened node closed in it.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    if !node_available() {
        eprintln!("skipping: node is not on PATH, and the render half needs it");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&SERVICES, "listen \"127.0.0.1:0\"\n");

    // One fire, run to completion, on a subscriber this leg then leaves open as the sender.
    let mut driver = Sse::admitted(port);
    let driver_id = driver.handshake();
    driver.frame(BUDGET);
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": driver_id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command: {body}");
    driver.frame_matching(BUDGET, |f| f["event"] == "run_ok");
    let corpus = runs_root(dir.path()).join("ops.kanshi");
    assert!(
        corpus.is_dir(),
        "the fire left a run corpus at {}",
        corpus.display()
    );

    // The late attach. Only the handshake and the `meta.snapshot` are read before the second
    // fire is posted: the daemon queues `welcome` before it builds the snapshot, so a fire
    // posted earlier could reach `busy` first and be in the snapshot. Read first, the snapshot
    // is the first run's rest, and the fire still races the relay's disk read, which follows
    // the snapshot. Every live frame for the fire queues behind whatever the relay is writing.
    let mut late = Sse::admitted(port);
    late.handshake();
    // `raw` keeps it verbatim, as the render below needs the page's board seeded by it.
    let mut raw = Vec::new();
    assert!(
        late.collect_frames(BUDGET, &mut raw, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {raw:?}"
    );
    assert_eq!(
        raw.len(),
        1,
        "the snapshot is the first forwarded frame: {raw:?}"
    );
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": driver_id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "the racing second fire: {body}");

    let saw_live = late.collect_frames(BUDGET, &mut raw, |f| f["type"] == "trace");
    assert!(
        saw_live,
        "the second fire's live trace never arrived; the stream carried {raw:?}"
    );
    // The snapshot opens the stream, as it does on every attach; everything after it is the
    // burst and the live frames.
    let frames: Vec<serde_json::Value> = raw
        .iter()
        .map(|line| serde_json::from_str(line).expect("a forwarded frame is JSON"))
        .collect();
    assert_eq!(
        frames[0]["meta"], "snapshot",
        "the first forwarded frame is still the attach snapshot: {:#}",
        frames[0]
    );

    // The tree: a replayed `opened` for the first fire's own node, naming the service
    // verbatim — its package intact through the `package.name` run dir.
    let opened: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f["type"] == "backfill" && f["event"]["op"] == "opened")
        .collect();
    assert!(
        !opened.is_empty(),
        "the burst replayed the finished run's tree; the stream carried {frames:#?}"
    );
    assert!(
        opened.iter().all(|f| f["service"] == BUSY),
        "…tagged with the service, verbatim: {opened:#?}"
    );
    assert!(
        opened
            .iter()
            .any(|f| f["event"]["node"]["label"] == "echo ライン one"),
        "…including the step the config runs: {opened:#?}"
    );
    // Whether the snapshot the late subscriber was sent has the service at rest (`armed`, not
    // busy), as the relay reads it. The second fire was posted only after the snapshot was
    // read, so it is never in it; but the first run's own wind-down could still show, and the
    // relay serves a run in flight for any service not at rest, by design.
    let entry = frames[0]["services"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["name"] == BUSY))
        .unwrap_or_else(|| panic!("the snapshot lists {BUSY}: {:#}", frames[0]));
    let at_rest = entry["state"] == "armed" && entry["busy_ms"] == 0;
    // At rest, the relay leaves a run begun after the snapshot to the live stream, so what it
    // serves is only finished runs. A finished run's trace closes every node it opens, so each
    // id the burst opens it also closes. This holds whether the racing second fire is still
    // running at the read (and so left to the live stream) or has already finished (and is
    // served whole), and fails the way the 2026-12-09 burst did — a run cut mid-write. A
    // snapshot not at rest is the busy case, where serving a run mid-run is the rule.
    if at_rest {
        let closed: Vec<u64> = frames
            .iter()
            .filter(|f| f["type"] == "backfill" && f["event"]["op"] == "closed")
            .filter_map(|f| f["event"]["id"].as_u64())
            .collect();
        let unclosed: Vec<&serde_json::Value> = opened
            .iter()
            .copied()
            .filter(|f| {
                !f["event"]["node"]["id"]
                    .as_u64()
                    .is_some_and(|id| closed.contains(&id))
            })
            .collect();
        assert!(
            unclosed.is_empty(),
            "every node the burst opens, it closes: a served run is a finished one: {unclosed:#?}"
        );
    } else {
        eprintln!(
            "the snapshot has {BUSY} not at rest, so a run in flight may be served: {entry:#}"
        );
    }

    // The log: the served `run.log` tail, already sanitized, carrying the fire's own output.
    let served: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f["type"] == "backfill_log")
        .collect();
    assert!(
        served
            .iter()
            .any(|f| f["line"].as_str().is_some_and(|l| l.contains("ライン one"))),
        "the burst served the run's own log tail: {served:#?}"
    );
    let last = served.last().expect("a served tail is not empty");
    assert_eq!(last["last"], true, "the final served line closes the burst");
    assert_eq!(
        served.iter().filter(|f| f["last"] == true).count(),
        1,
        "…and it is the only one that does"
    );
    assert!(
        served
            .iter()
            .all(|f| f["stamp"]["year"].as_i64().is_some_and(|y| y > 2000)),
        "…each carrying the civil stamp its `run.log` line was persisted with, parsed rather \
         than degraded to the zero sentinel: {served:#?}"
    );

    // The ordering, which is the half a burst injected anywhere else would fail.
    let last_backfilled = frames
        .iter()
        .rposition(|f| f["type"] == "backfill" || f["type"] == "backfill_log")
        .expect("the burst is on the stream");
    let first_live = frames
        .iter()
        .position(|f| f["type"] == "trace")
        .expect("the racing fire's trace is on the stream");
    assert!(
        last_backfilled < first_live,
        "every backfilled frame precedes the first live trace ({last_backfilled} vs \
         {first_live}); the stream carried {frames:#?}"
    );

    // …and the page really draws it. The collected JSONL is exactly what a browser's fold
    // would have seen, rendered through the plugin's own modules with `o` into the run view of
    // the service's row on the flat board — the snapshot's order, which is the board's — then
    // `Tab` onto the tree pane.
    let row = frames[0]["services"]
        .as_array()
        .expect("the snapshot carries a services array")
        .iter()
        .position(|s| s["name"] == BUSY)
        .unwrap_or_else(|| panic!("the snapshot lists {BUSY}: {:#}", frames[0]));
    let open = format!("{}o", "j".repeat(row));
    let jsonl = dir.path().join("late-attach.jsonl");
    std::fs::write(&jsonl, format!("{}\n", raw.join("\n"))).expect("write the collected frames");
    let log_pane = render_through_plugin(&plugin_root(), &jsonl, "0.0.0", &open);
    let log_text = (0..usize::from(DRIFT_ROWS))
        .map(|at| log_pane.row_text(at))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        log_text.contains("ライン one"),
        "the run view's log pane is not empty:\n{}",
        log_pane.render()
    );
    let tree_pane = render_through_plugin(&plugin_root(), &jsonl, "0.0.0", &format!("{open}\t"));
    let tree_text = (0..usize::from(DRIFT_ROWS))
        .map(|at| tree_pane.row_text(at))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        tree_text.contains("echo ライン one"),
        "…and neither is its tree pane:\n{}",
        tree_pane.render()
    );
}

#[test]
fn an_unreadable_runs_dir_starts_anyway_says_so_once_and_flashes_every_tab() {
    // The card's third criterion, and the shape of the fault it fixes. A `runs_dir` that is
    // not there is **not** a startup failure: `<state dir>/runs` is made by the daemon the
    // first time a service fires, so a fresh install has none and a relay that refused to
    // come up over it would be worse than one that finds nothing to read.
    //
    // Four halves, and the split between the last two is the whole design: the stderr
    // sentence is a **report**, written once at start, while the verdict is resolved **per
    // burst**. Two tabs therefore see two flashes while the daemon log still holds exactly
    // one `err` line.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let missing = "/nonexistent/afkd-web_top/does-not-exist";
    let (daemon, dir, port) = daemon_serving(
        &SERVICES,
        &format!("listen \"127.0.0.1:0\"\nruns_dir \"{missing}\"\n"),
    );

    // It came up, and it serves.
    let (status, _, page) = get(port, "/");
    assert_eq!(status, 200, "the relay serves its page anyway: {page}");

    // Both tabs are told, on the stream, in the relay's own voice — which is what the page
    // turns into a flash.
    for tab in 1..=2 {
        let mut sse = Sse::admitted(port);
        sse.handshake();
        let mut raw = Vec::new();
        let told = sse.collect_frames(Duration::from_secs(3), &mut raw, |f| f["meta"] == "error");
        assert!(
            told,
            "tab {tab} was told why its run view is empty; the stream carried {raw:?}"
        );
        let frames: Vec<serde_json::Value> = raw
            .iter()
            .map(|line| serde_json::from_str(line).expect("a forwarded frame is JSON"))
            .collect();
        assert_eq!(frames[0]["meta"], "snapshot", "tab {tab} is seeded first");
        let refusal = frames
            .last()
            .expect("the refusal is the frame collection ended on");
        let message = refusal["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(missing) && message.contains(NAME),
            "tab {tab}'s refusal names the path it tried, in this relay's own voice: {refusal:#}"
        );
        // …and nothing follows it: nothing is served off a path that is not there, and
        // nothing is in flight on the temp root.
        assert!(
            !frames
                .iter()
                .any(|f| f["type"] == "backfill" || f["type"] == "backfill_log"),
            "tab {tab} was served nothing off a path that is not there, with no run in \
             flight: {frames:#?}"
        );

        // The flash the criterion names, read where a flash lives — off the **rendered
        // screen**, through the page's own `noteFrame`, rather than off the frame again.
        if node_available() {
            let jsonl = dir.path().join(format!("refused-{tab}.jsonl"));
            std::fs::write(&jsonl, format!("{}\n", raw.join("\n"))).expect("write the frames");
            let screen = render_through_plugin(&plugin_root(), &jsonl, "0.0.0", "");
            let text = (0..usize::from(DRIFT_ROWS))
                .map(|at| screen.row_text(at))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains(missing),
                "tab {tab}'s page flashes the path it tried:\n{}",
                screen.render()
            );
        }
    }

    daemon.signal(libc::SIGTERM);
    let out = daemon.reap(BUDGET);
    assert_eq!(out.status.code(), Some(0), "a clean drain");
    let log = std::fs::read_to_string(daemon_log(dir.path())).expect("daemon log");
    let sentences: Vec<&str> = log
        .lines()
        .filter(|l| l.contains(&format!("companion {NAME}: err")))
        .collect();
    assert_eq!(
        sentences.len(),
        1,
        "exactly one sentence on stderr for the whole run, not one per attach:\n{log}"
    );
    assert!(
        sentences[0].contains(missing),
        "…and it names the path it tried: {}",
        sentences[0]
    );
    assert!(
        !log.contains("\"type\": \"backfill\""),
        "nothing was backfilled off a path that is not there:\n{log}"
    );
}

#[test]
fn a_runs_dir_that_appears_after_the_daemon_started_is_served() {
    // The anti-latch. `<state dir>/runs` does not exist until a service first fires, so a
    // verdict remembered from start would mean **no backfill ever** on a fresh install, even
    // once the corpus appeared — and would still pass the leg above, which is why this one
    // exists. The base named here is absent when the daemon starts and is filled in before
    // the attach; a subscriber must then be served a real burst.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let dir = v2_home_with(&SERVICES);
    let late = dir.path().join("late-runs");
    let (out, err, code) = install_relay(dir.path());
    assert_eq!(code, Some(0), "installing the shipped relay: {out}{err}");
    write_settings_file(
        dir.path(),
        &format!("listen \"127.0.0.1:0\"\nruns_dir \"{}\"\n", late.display()),
    );
    assert!(!late.exists(), "the base really is absent at start");

    let _daemon = spawn_headless_streaming(dir.path(), &[]);
    let port = relay_port(dir.path());

    // Fire once, so the daemon writes a real run corpus of its own…
    let mut driver = Sse::admitted(port);
    let driver_id = driver.handshake();
    driver.frame(BUDGET);
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": driver_id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command: {body}");
    driver.frame_matching(BUDGET, |f| f["event"] == "run_ok");

    // …then put it where the setting points, **after** the relay started.
    std::fs::create_dir_all(&late).expect("mk the late base");
    copy_tree(&runs_root(dir.path()), &late);

    let mut sse = Sse::admitted(port);
    sse.handshake();
    assert_eq!(sse.frame(BUDGET)["meta"], "snapshot", "the tab is seeded");
    let replayed = sse.frame_matching(BUDGET, |f| f["type"] == "backfill" || f["meta"] == "error");
    assert_eq!(
        replayed["type"], "backfill",
        "a base that appeared after start is read, not remembered as missing: {replayed:#}"
    );
    assert_eq!(
        replayed["service"], BUSY,
        "…for the service whose corpus was put there: {replayed:#}"
    );
}

/// The real run dirs of [`BUSY`] under the runs root `base`: the sub-dirs of its segment that
/// hold a `trace.jsonl`, or none when the segment is not there.
fn run_dirs(base: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(base.join("ops.kanshi")) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.expect("a run dir entry").path())
        .filter(|path| path.join("trace.jsonl").is_file())
        .collect()
}

/// The frames a tab opened now is served, up to the `run.log` tail's last line, parsed.
/// Panics when no tail closes, quoting what the stream did carry.
fn late_burst(port: u16) -> Vec<serde_json::Value> {
    let mut late = Sse::admitted(port);
    late.handshake();
    let mut raw = Vec::new();
    let tailed = late.collect_frames(BUDGET, &mut raw, |f| {
        f["type"] == "backfill_log" && f["last"] == true
    });
    assert!(
        tailed,
        "the late tab was served no run.log tail; the stream carried {raw:?}"
    );
    raw.iter()
        .map(|line| serde_json::from_str(line).expect("a forwarded frame is JSON"))
        .collect()
}

/// The labels of the nodes `frames` replays as `opened` backfill, each asserted to name
/// [`BUSY`].
fn backfilled_labels(frames: &[serde_json::Value]) -> Vec<&str> {
    frames
        .iter()
        .filter(|f| f["type"] == "backfill" && f["event"]["op"] == "opened")
        .map(|f| {
            assert_eq!(
                f["service"], BUSY,
                "a replayed node names its service: {f:#}"
            );
            f["event"]["node"]["label"].as_str().unwrap_or_default()
        })
        .collect()
}

#[test]
fn a_tab_opened_mid_run_is_served_the_run_in_flight_off_the_daemons_temp_dir() {
    // Under the default `keep_runs on_fail` a run in flight lives under the daemon's
    // `$TMPDIR/afkd/runs/`, and nothing of it is under `<state>/runs` until it fails. `afkd
    // top` attached now shows its tree and its log so far, and so must a tab: this leg holds
    // a run in flight, opens a second subscriber, and asserts its burst carries both.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&ON_FAIL_SERVICES, "listen \"127.0.0.1:0\"\n");

    let mut driver = Sse::admitted(port);
    let driver_id = driver.handshake();
    driver.frame(BUDGET);
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": driver_id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command: {body}");
    driver.frame_matching(BUDGET, |f| f["event"] == "run_started");

    // Wait until the run holds: its `run.log` names the hold step, which opens only once the
    // echo before it has closed, so the echo is on disk before the tab attaches.
    let live = temp_root(dir.path()).join("afkd").join("runs");
    let deadline = Instant::now() + BUDGET;
    let held = loop {
        let held = run_dirs(&live).into_iter().find(|run| {
            std::fs::read_to_string(run.join("run.log")).is_ok_and(|log| log.contains(HOLD_STEP))
        });
        if held.is_some() || Instant::now() >= deadline {
            break held;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let held = held.unwrap_or_else(|| {
        panic!(
            "no run held in flight under {}: {:?}",
            live.display(),
            run_dirs(&live)
        )
    });
    assert_eq!(
        run_dirs(&runs_root(dir.path())),
        Vec::<PathBuf>::new(),
        "nothing of the run is kept while it runs, so what the tab is served came off {}",
        held.display()
    );

    let frames = late_burst(port);
    assert_eq!(
        frames[0]["meta"], "snapshot",
        "the attach snapshot opens the stream: {:#}",
        frames[0]
    );
    assert!(
        frames
            .iter()
            .skip(1)
            .all(|f| f["type"] != "meta" || f["meta"] != "error"),
        "the burst is not a fault: {frames:#?}"
    );
    let labels = backfilled_labels(&frames);
    assert!(
        labels.contains(&"echo ライン one") && labels.contains(&HOLD_STEP),
        "the burst replayed the run's tree so far, the step in flight included: {labels:?}"
    );
    let served: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f["type"] == "backfill_log")
        .collect();
    assert!(
        served
            .iter()
            .any(|f| f["line"].as_str().is_some_and(|l| l.contains("ライン one"))),
        "the burst served the run's log so far: {served:#?}"
    );
    assert_eq!(
        served.iter().filter(|f| f["last"] == true).count(),
        1,
        "exactly one served line closes the tail"
    );
    assert!(
        served.iter().all(|f| f["busy"] == true),
        "every served line says the service is busy, as the snapshot reads it: {served:#?}"
    );

    // Release the run, so the daemon drains a finished one.
    std::fs::write(dir.path().join(HOLD_FILE), "").expect("release the run");
    driver.frame_matching(BUDGET, |f| f["event"] == "run_ok");
}

#[test]
fn a_failed_run_of_an_on_fail_service_is_served_off_the_state_dir() {
    // The other half of `keep_runs on_fail`: a failed run is moved from the daemon's temp dir
    // to `<state>/runs`, and a tab opened after it is served it from there.
    if !python3_available() {
        eprintln!("skipping: python3 is not on PATH, and the relay is python");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&ON_FAIL_SERVICES, "listen \"127.0.0.1:0\"\n");
    std::fs::write(dir.path().join(HOLD_FILE), "").expect("let the run past its hold");
    std::fs::write(dir.path().join(FAIL_FILE), "").expect("fail the run");

    let mut driver = Sse::admitted(port);
    let driver_id = driver.handshake();
    driver.frame(BUDGET);
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": driver_id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command: {body}");
    driver.frame_matching(BUDGET, |f| f["event"] == "run_failed");

    // Wait until the move is done: the run kept, and nothing left on the temp root.
    let live = temp_root(dir.path()).join("afkd").join("runs");
    let deadline = Instant::now() + BUDGET;
    while !(run_dirs(&runs_root(dir.path())).len() == 1 && run_dirs(&live).is_empty())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        run_dirs(&runs_root(dir.path())).len(),
        1,
        "the failed run is kept under {}",
        runs_root(dir.path()).display()
    );
    assert_eq!(
        run_dirs(&live),
        Vec::<PathBuf>::new(),
        "…and gone from the temp root"
    );

    let frames = late_burst(port);
    assert_eq!(
        frames[0]["meta"], "snapshot",
        "the attach snapshot opens the stream: {:#}",
        frames[0]
    );
    let labels = backfilled_labels(&frames);
    assert!(
        labels.contains(&"echo ライン one") && labels.contains(&"test ! -e broken"),
        "the burst replayed the failed run's tree, its failing step included: {labels:?}"
    );
    let served: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f["type"] == "backfill_log")
        .collect();
    assert!(
        served
            .iter()
            .any(|f| f["line"].as_str().is_some_and(|l| l.contains("ライン one"))),
        "the burst served the failed run's log: {served:#?}"
    );
    assert!(
        served.iter().all(|f| f["busy"] == false),
        "a finished run's tail is not a busy one: {served:#?}"
    );
}

#[test]
fn the_plugin_tree_imports_nothing_outside_the_standard_library() {
    // AC7. afkd never builds a plugin, so the relay runs on a host with no toolchain —
    // which is only true while every import resolves out of the standard library. The
    // allowlist is written here rather than derived, so a new import is a deliberate edit to
    // this file and not a silent dependency; when python3 is present the interpreter's own
    // `sys.stdlib_module_names` is the real oracle on top.
    const ALLOWED: &[&str] = &[
        "http",
        "json",
        "os",
        "socket",
        "stat",
        "sys",
        "threading",
        "time",
        "unicodedata",
        "urllib",
    ];

    let mut imported: Vec<(String, String)> = Vec::new();
    for entry in std::fs::read_dir(plugin_root()).expect("read the plugin tree") {
        let path = entry.expect("a directory entry").path();
        if !path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Matched by shebang, not by extension: the program is `web_top`, with no suffix.
        let is_python = path.extension().is_some_and(|e| e == "py")
            || text.starts_with("#!/usr/bin/env python3");
        if !is_python {
            continue;
        }
        let file = path
            .file_name()
            .expect("a leaf")
            .to_string_lossy()
            .into_owned();
        for line in text.lines() {
            let module = line
                .strip_prefix("import ")
                .or_else(|| line.strip_prefix("from "))
                .map(|rest| rest.split([' ', '.', ',']).next().unwrap_or("").to_string());
            if let Some(module) = module.filter(|m| !m.is_empty()) {
                imported.push((file.clone(), module));
            }
        }
    }
    assert!(
        imported.iter().any(|(file, _)| file == "web_top"),
        "the walk found the relay itself; it collected {imported:?}"
    );
    for (file, module) in &imported {
        assert!(
            ALLOWED.contains(&module.as_str()),
            "{file} imports `{module}`, which is not in this test's allowlist — add it here \
             deliberately, and only if it is standard library"
        );
    }

    if !python3_available() {
        eprintln!("skipping the interpreter's own oracle: python3 is not on PATH");
        return;
    }
    let probe = format!(
        "import sys; print(','.join(m for m in {:?} if m not in sys.stdlib_module_names))",
        ALLOWED
    );
    let out = Command::new(python3_path())
        .args(["-c", &probe])
        .output()
        .expect("run python3");
    let outside = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(
        outside.is_empty(),
        "this test's allowlist names {outside}, which python does not ship"
    );
}

/// Whether `node` is on PATH — the `python3_available` idiom, so a node-less CI image skips
/// this leg loudly rather than reddening. `node --test` is the only runner the plugin's
/// javascript has, and this is the only place `cargo test` reaches it.
fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
fn the_plugins_own_suites_run_under_node() {
    // The plugin's fold, its keymap, its layout, its session, its key seam and its painter are
    // javascript. The release workflow runs these suites too, but on a host with no afkd, so
    // every test in them that reads afkd's Rust is skipped there. Here `cargo test` shells out
    // to `node --test` over each one with this run's environment, `AFKD_SRC` included, and
    // fails on its exit code — so a broken fold, a dashboard that stopped laying out the way
    // its committed golden screens say it does, or a transcription the Rust has moved away
    // from reddens the same run the screen diffs do.
    //
    // The seven besides `sources.test.mjs` are fixture-driven — every expectation comes off the
    // recorded captures under `fixtures/` — so this leg also proves those files are still
    // readable and still hold the variety each test opens by asserting. `sources.test.mjs`
    // checks that every afkd file the suites read is still where they read it, by name. Two of
    // the seven reach further still: `keymap.test.mjs` reads afkd's `crates/lang/src/keymap.rs`
    // and holds the page's transcription of `DEFAULT_KEYS` to it row for row, so a rebind in the
    // Rust reddens the javascript in the same run; and `backfill.test.mjs` spawns the relay
    // itself (`web_top --backfill …`), so the disk read is exercised as it ships rather than
    // re-stated in javascript.
    if !node_available() {
        eprintln!("skipping: node is not on PATH, and the plugin's suites are javascript");
        return;
    }
    let mut passed = 0u32;
    for name in [
        "backfill.test.mjs",
        "fold.test.mjs",
        "keymap.test.mjs",
        "layout.test.mjs",
        "paint.test.mjs",
        "session.test.mjs",
        "input.test.mjs",
        "sources.test.mjs",
    ] {
        let suite = plugin_root().join(name);
        assert!(suite.is_file(), "{name} ships beside the module it covers");

        let out = Command::new("node")
            .arg("--test")
            .arg(&suite)
            .current_dir(plugin_root())
            .output()
            .expect("run node --test");
        let report = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "`node --test {}` is red:\n{report}",
            suite.display()
        );
        // A runner that found no test file exits 0 with nothing run, which would make this
        // leg a silent pass forever.
        passed += report
            .lines()
            .find_map(|line| line.trim().strip_prefix("# pass "))
            .or_else(|| {
                report
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("ℹ pass "))
            })
            .and_then(|n| n.trim().parse::<u32>().ok())
            .unwrap_or_else(|| panic!("node --test reported no pass count for {name}:\n{report}"));
    }
    // A floor over all eight suites, so it only ever under-counts: a test added to any of them
    // is not a reason to touch this number, and a suite that stopped running is.
    assert!(passed >= 112, "the suites really ran ({passed} tests)");
}

// --- the drift leg: the plugin's screen against the terminal's own ----------------------

/// The grid both screens are captured on. Wide enough that all five list columns render —
/// the list sheds `Last Activity` and `Next Run` on a narrow terminal — and tall enough to
/// hold the whole footer, which is one of the things compared.
const DRIFT_COLS: u16 = 100;
const DRIFT_ROWS: u16 = 30;

/// The terminal every `afk top` leg runs: `COLORTERM=truecolor`, so afkd top paints the 24-bit
/// night look web_top pictures (`palette::detect`), whatever the launching shell advertises;
/// `NO_COLOR` empty, which afkd reads as unset, so an ambient one cannot flatten it; and a
/// `TERM`, `TERM_PROGRAM` and `WT_SESSION` that name no terminal drawing the Powerline caps
/// (`palette::draws_round_caps`), so afkd top closes its footer badges and load chips with the
/// blank ends web_top draws, even when the launching shell is kitty, ghostty, WezTerm or
/// Windows Terminal.
const TOP_TERM_ENV: [(&str, &str); 5] = [
    ("COLORTERM", "truecolor"),
    ("NO_COLOR", ""),
    ("TERM", "xterm-256color"),
    ("TERM_PROGRAM", ""),
    ("WT_SESSION", ""),
];

/// The board the drift leg diffs, chosen for what the comparison has to carry rather than
/// for what a daemon does:
///
/// - `janitor` — a cadence, so the `Trigger`/`Next Run` cells are full;
/// - `ops.kanshi` — packaged, with a wide-glyph description, so the grouped arm spells its
///   leaf under the `ops` header and the flat arm its whole name — each surface strips the
///   package for itself, and a name either side mis-spells pushes its own row's later cells
///   out of the spans the column header marks out. It is also the one the **run-view** leg
///   fires, which is what its `on_run` is shaped for and why it is what it is: a proc call
///   opens a node, so `outer` calling `inner` puts a non-last container on the tree with a
///   container under it, whose children carry the `│  ` guide rail — a flat tree would let
///   the depth claim pass vacuously — and the failing `seq 1 6` is both the `✗` beside the
///   `✓`s and a leaf whose six tagged lines auto-expand to `BODY_ELIDE` body rows plus a
///   `… 1 more` elision. Every line it prints is sized under [`LOG_MESSAGE_BUDGET`], so
///   neither log pane wraps;
/// - `ops.backup` — the group's second member, so both tree connectors are on screen, and
///   the one the overview leg reloads onto a changed step ([`RELOADED`]), so its row is a
///   service re-armed on its new config;
/// - `never` — `manual`, and the one the leg stops, so a second badge (`□ Stopped`) and a
///   `1 down` segment of the header are on the board.
///
/// No `queue`: with no lanes configured neither surface draws a `Queues` section, so the one
/// part of the overview the plugin diverges on by design is absent by construction rather
/// than suppressed. [`ledger_config`] adds the lane back for the ledger leg
/// ([`web_tops_divergences_from_afkd_top_are_exactly_the_ledgers`]), which holds that
/// divergence to [`LEDGER`].
const DRIFT_SERVICES: Tree = Tree {
    main: DRIFT_MAIN,
    packages: &[("ops", DRIFT_OPS)],
};

/// [`DRIFT_SERVICES`]' `daemon.afk`: the two services in `main`.
const DRIFT_MAIN: &str = r#"import "afkd"; import "svc:interval"; import "svc:manual"

import "ops"

janitor :: service(interval) {
  description "sweeps the floor"
  every       1h

  on_run proc(run: afkd.Run) {
    $ true
  }
}

never :: service(manual) {
  on_run proc(run: afkd.Run) {
    $ true
  }
}
"#;

/// [`DRIFT_SERVICES`]' `ops` package.
const DRIFT_OPS: &str = r#"import "afkd"; import "svc:interval"

kanshi :: service(interval) {
  description "ウェブ — the wide one"
  every       1h

  on_run proc(run: afkd.Run) {
    outer()
    $ seq 1 6 && false
  }
}

outer :: proc() {
  inner()
}

inner :: proc() {
  $ echo ライン deep
}

backup :: service(interval) {
  every 1h

  on_run proc(run: afkd.Run) {
    $ true
  }
}
"#;

/// The service the drift leg stops, so the board it compares carries two distinct badges.
const STOPPED: &str = "never";

/// The service the drift leg reloads onto a changed step. Idle when the reload lands, it is
/// re-armed on its new config at once; afkd marks a service stale only while its run holds, so
/// no row of the board this leg compares carries [`STALE_MARKER`].
const RELOADED: &str = "ops.backup";

/// `layout::STALE_MARKER`, the cobweb a service whose config changed under its running run
/// carries until the run ends — and the one VS16 glyph afkd top draws on a service row. Its
/// base **has** an emoji presentation sequence, so `unicode-width` gives it two cells for the
/// selector alone, and a surface that ignores the selector pads the row apart. No fixture
/// here holds a run across a reload, so it is on no compared screen; both sources are held to
/// measure it alike by
/// `every_variation_selector_glyph_measures_alike_in_afkd_top_and_web_top`.
const STALE_MARKER: &str = "\u{1F578}\u{FE0F}";

/// [`DRIFT_SERVICES`]' `ops` package with [`RELOADED`]'s step changed, so a reload over it
/// replaces the armed service with one on the new config.
fn restaged_ops() -> String {
    const STEP: &str = "    $ true\n";
    // A fixture edit that gave another service the same step would otherwise change that
    // one too, and the reload would re-arm a row this leg never named.
    assert_eq!(
        DRIFT_OPS.matches(STEP).count(),
        1,
        "`DRIFT_OPS` runs `$ true` once, in `backup`; the restage is no longer aimed at it"
    );
    DRIFT_OPS.replace(STEP, "    $ true; true\n")
}

/// What has to be on a screen before comparing it means anything: the fixture's five rows,
/// two distinct badges among them, and the footer's five key badges, each read as two hints,
/// its key and its label. They are the floors [`drift`]
/// closes with **and** the condition the terminal's own capture waits for, deliberately the
/// same numbers — a screen caught mid-paint then fails the wait, with itself printed, rather
/// than reading downstream as a row or a hint the plugin is missing.
const SERVICE_ROW_FLOOR: usize = 5;
const BADGE_FLOOR: usize = 2;
const FOOTER_HINT_FLOOR: usize = 10;

/// One reconstructed screen as **columns**: `grid[row][col]` is that cell's contents, and a
/// wide glyph's covered cell is the empty string beside it.
///
/// Columns rather than characters because a char-index slice cannot survive `🕸️` or a CJK
/// description: the terminal's grid and the plugin's own `textWidth` both put a wide glyph in
/// one cell and leave the next empty, and this is the one shape in which the two are comparable.
struct Screen {
    grid: Vec<Vec<String>>,
}

impl Screen {
    /// Row `at` as one string — for a human reading a failure, and for the blank-row tests
    /// the readers below key off.
    fn row_text(&self, at: usize) -> String {
        self.grid[at].concat()
    }

    /// The index of the column header — the first row whose leading segment is `Service`.
    /// `None` when the screen has no list on it at all, which is a failure with its own
    /// sentence rather than a panic that would print only one of the two screens.
    fn column_header_row(&self) -> Option<usize> {
        (0..self.grid.len()).find(|&at| {
            segments(&self.grid[at])
                .first()
                .is_some_and(|(label, _)| label == "Service")
        })
    }

    /// The column header's labels, each with the screen column it starts at.
    fn column_header(&self) -> Option<Vec<(String, usize)>> {
        self.column_header_row().map(|at| segments(&self.grid[at]))
    }

    /// Whether row `at` is a `─` rule: it has ink, and all of it is `─`. The night look draws
    /// one under the host-load strip and one above the footer, where a 16-colour terminal
    /// leaves the first row blank and draws nothing, so the readers below stop at a rule as
    /// they stop at a blank row.
    fn is_rule(&self, at: usize) -> bool {
        let text = self.row_text(at);
        let ink = text.trim();
        !ink.is_empty() && ink.chars().all(|c| c == '─')
    }

    /// Whether row `at` ends a run of rows: a blank row or a [rule](Self::is_rule).
    fn ends_run(&self, at: usize) -> bool {
        self.row_text(at).trim().is_empty() || self.is_rule(at)
    }

    /// The service rows: everything between the column header and the first blank row or
    /// rule under it. A blank row is the list's own end on both surfaces — the terminal pads
    /// the body out to the footer, and so does `layout()` — and a body that fills to the
    /// footer ends on the rule above it.
    fn service_rows(&self) -> Vec<&[String]> {
        let Some(header) = self.column_header_row() else {
            return Vec::new();
        };
        (header + 1..self.grid.len())
            .take_while(|&at| !self.ends_run(at))
            .map(|at| self.grid[at].as_slice())
            .collect()
    }

    /// The footer's hints, sorted: the maximal trailing run of non-blank rows, each split on
    /// the runs of two-or-more blanks that separate one hint from the next.
    ///
    /// Sorted rather than positional, because the footer's *shelf* — which hint sits in
    /// which row — is a width shed both surfaces compute for themselves, and the card scopes
    /// this to the hint **set**.
    fn footer_hints(&self) -> Vec<String> {
        let mut hints: Vec<String> = (self.footer_start()..self.grid.len())
            .flat_map(|at| segments(&self.grid[at]).into_iter().map(|(text, _)| text))
            .collect();
        hints.sort();
        hints
    }

    /// The first row of the footer: the start of the maximal trailing run of non-blank rows,
    /// which stops at the rule above the footer where the screen draws one.
    /// Factored out of [`footer_hints`](Self::footer_hints) rather than open-coded twice, so
    /// the run view's body reader and the hint reader cannot disagree about where the body
    /// stops — a pane that overflowed its viewport would otherwise be swallowed by one and
    /// kept by the other.
    fn footer_start(&self) -> usize {
        let mut at = self.grid.len();
        while at > 0 && !self.ends_run(at - 1) {
            at -= 1;
        }
        at
    }

    /// The screen column of row `at`'s first ink, or `None` on a blank row.
    ///
    /// Its own reader because it is the one claim [`normalise`] structurally **cannot** make:
    /// that reader splits on whitespace, so every blank before the first token produces no
    /// token at all and a lead-in is invisible downstream of it. Built on the same two
    /// predicates [`segments`] reads ink with — a rendered blank is background, and the empty
    /// covered half of a wide glyph carries no ink of its own — so the two cannot drift about
    /// what "ink" is.
    fn first_ink(&self, at: usize) -> Option<usize> {
        self.grid[at]
            .iter()
            .position(|cell| !is_gap(cell) && !cell.is_empty())
    }

    /// The run view's shown pane title row, **verbatim** but for its right pad — `Tree`, or
    /// `Log · <scope>`. Not read through [`segments`]: a title's parts are single-space
    /// joined, so a collapse would have nothing to do, and the untrimmed head is what would
    /// show a lead-in the title is not supposed to have.
    fn pane_title(&self) -> String {
        self.row_text(PANE_TITLE_ROW).trim_end().to_string()
    }

    /// The run view's shown pane body: the rows between its title band and the footer, with
    /// the pane's own trailing blanks dropped — both surfaces pad an under-filled viewport
    /// out to the footer.
    fn pane_body(&self) -> Vec<&[String]> {
        let mut rows: Vec<&[String]> = (PANE_BODY_ROW..self.footer_start())
            .map(|at| self.grid[at].as_slice())
            .collect();
        while rows
            .last()
            .is_some_and(|row| row.concat().trim().is_empty())
        {
            rows.pop();
        }
        rows
    }

    /// The body rows' last column, concatenated — the one-column scrollbar gutter both panes
    /// reserve (`shell::render_log_pane`/`render_tree_pane`, `layout.mjs`'s `scrollbarOf`).
    /// A pane that overflowed its viewport paints `░`/`█` down it on every row, which would
    /// also make [`footer_start`](Self::footer_start)'s trailing-run scan swallow the pane;
    /// the leg asserts this is blank so that shows up as its own sentence rather than as a
    /// footer with no hints on it.
    fn scrollbar_gutter(&self) -> String {
        (PANE_BODY_ROW..self.footer_start())
            .filter_map(|at| self.grid[at].last().cloned())
            .collect()
    }

    /// The whole screen as numbered rows, for a failure message. Both screens go into every
    /// one: a drift is only readable next to the thing it drifted from.
    fn render(&self) -> String {
        self.grid
            .iter()
            .enumerate()
            .map(|(at, row)| format!("{at:2} |{}|", row.concat().trim_end()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Whether a grid cell is background — a **rendered** blank. The empty string is not one: it
/// is the cell a wide glyph covers, and counting it as a gap would split a name in two.
fn is_gap(cell: &str) -> bool {
    !cell.is_empty() && cell.chars().all(char::is_whitespace)
}

/// A row's ink, split into segments at every run of two-or-more rendered blanks, each paired
/// with the screen column it starts at. One space inside a segment is kept, which is what
/// keeps `Last Activity` and `Ctrl+R reload` whole while `Service`/`State` stay apart.
fn segments(row: &[String]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut text = String::new();
    let mut gap = 0usize;
    for (at, cell) in row.iter().enumerate() {
        if is_gap(cell) {
            gap += 1;
            if gap >= 2 {
                if let Some(from) = start.take() {
                    out.push((text.trim_end().to_string(), from));
                    text.clear();
                }
            } else if start.is_some() {
                text.push_str(cell);
            }
            continue;
        }
        // The covered half of a wide glyph carries no ink and opens no gap.
        if cell.is_empty() {
            continue;
        }
        gap = 0;
        start.get_or_insert(at);
        text.push_str(cell);
    }
    if let Some(from) = start {
        out.push((text.trim_end().to_string(), from));
    }
    out
}

/// Whether `token` is a duration as both surfaces spell one — `0s`, `59m`, `1h`, `3d`,
/// `120ms`. `format_elapsed` and `formatElapsed` each emit at most two of these side by side
/// (`59m 54s`), so every token normalises on its own.
fn is_duration(token: &str) -> bool {
    let digits = token.chars().take_while(char::is_ascii_digit).count();
    let (head, unit) = token.split_at(digits);
    !head.is_empty() && !unit.is_empty() && unit.chars().all(|c| matches!(c, 'd' | 'h' | 'm' | 's'))
}

/// The placeholder a reading `token` stands in for, `None` when it is not a reading:
/// elapseds and countdowns (`<t>`), the cost (`<cost>`), and the token tally (`<tok>`, known
/// by the `tok` that follows it). [`normalise`] and [`column_cell`] both read through this, so
/// the two cannot drift on what a reading is.
fn placeholder(token: &str, next: Option<&str>) -> Option<&'static str> {
    if is_duration(token) {
        Some("<t>")
    } else if token.starts_with('$') {
        Some("<cost>")
    } else if next == Some("tok") {
        Some("<tok>")
    } else {
        None
    }
}

/// The column `liveness_cell` fills: the age since a service's last output, which reads `now`
/// under a second and a duration from then on.
const AGE_COLUMN: &str = "Last Activity";

/// The placeholder `token` stands in for in `label`'s cell: a [`placeholder`], or `<t>` for the
/// [`AGE_COLUMN`]'s `now`. The two captures are a moment apart, so one surface can read `now`
/// where the other already reads `1s`, and that is one reading. An empty cell still differs from
/// a filled one, because it has no token to swap.
fn cell_placeholder(label: &str, token: &str, next: Option<&str>) -> Option<&'static str> {
    placeholder(token, next).or_else(|| (label == AGE_COLUMN && token == "now").then_some("<t>"))
}

/// Every reading that moves between the two captures, replaced by a [`placeholder`]:
/// elapseds, countdowns, the token tally and the cost.
///
/// The two screens are seconds apart by construction — one is a live terminal, the other a
/// fold of the frames captured before it attached — so asserting on any of these would make
/// the leg flap rather than gate anything. Whitespace collapses on the way through: this
/// serves the header line, the footer hints and the tree segments, where content is the
/// claim. A column cell keeps its whitespace, in [`column_cell`].
fn normalise(text: &str) -> String {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    tokens
        .iter()
        .enumerate()
        .map(|(at, token)| placeholder(token, tokens.get(at + 1).copied()).unwrap_or(token))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The header line reduced to its shape: its segments normalised and rejoined with one
/// marker, so `afkd <version> · ● Running <t> · 3 up · 1 down ‖ <tok> tok · <cost>` is what
/// the two are held to — the counts and the version exactly, the readings not at all.
fn header_shape(row: &[String]) -> String {
    segments(row)
        .into_iter()
        .map(|(text, _)| normalise(&text))
        .collect::<Vec<_>>()
        .join(" ‖ ")
}

/// Each column header label with the screen columns it owns: from its own start to the next
/// label's, the last one to the right edge.
fn column_spans(header: &[(String, usize)], cols: usize) -> Vec<(String, (usize, usize))> {
    header
        .iter()
        .enumerate()
        .map(|(at, (label, start))| {
            let end = header.get(at + 1).map_or(cols, |(_, next)| *next);
            (label.clone(), (*start, end))
        })
        .collect()
}

/// One column's cell off a row as its *content*: the slice its column header's span marks
/// out, trimmed, its internal whitespace collapsed, its readings normalised. The floors and
/// row lookups read this ([`badges`], [`has_countdown`], the `├` and `kanshi` finds), and so
/// does the ledger's `Queues` compare; an overview cell is *compared* through
/// [`column_cell`].
fn cell_text(row: &[String], (from, to): (usize, usize)) -> String {
    normalise(&row[from.min(row.len())..to.min(row.len())].concat())
}

/// The columns `layout::Column::align` flushes right — the two durations, whose magnitudes
/// stack on one screen column.
const RIGHT_FLUSHED: [&str; 2] = ["Last Activity", "Next Run"];

/// One column's cell as the comparison reads it: the slice **verbatim**, every whitespace
/// run kept — the leading pad, the interior runs and the trailing pad — with only its
/// readings swapped for their [`cell_placeholder`]s, the [`AGE_COLUMN`]'s `now` among them.
/// The covered half of a wide glyph is `""` and always follows its glyph, so any shift inside
/// the span moves a pad, and comparing this string is comparing the cell column for column.
///
/// A cell that holds a reading gives up one pad: the one on its **free** side — the leading
/// pad of a [`RIGHT_FLUSHED`] column, the trailing pad of a left-aligned one. That pad is as
/// wide as the reading, and the two captures are seconds apart by construction (`9s` against
/// `12s`), so it would flap; the other edge is the alignment, and it holds still.
fn column_cell(row: &[String], label: &str, (from, to): (usize, usize)) -> String {
    let slice = row[from.min(row.len())..to.min(row.len())].concat();
    let tokens: Vec<&str> = slice.split_whitespace().collect();
    let (mut cell, mut rest, mut read) = (String::new(), slice.as_str(), false);
    for (at, token) in tokens.iter().enumerate() {
        let pad = rest.len() - rest.trim_start().len();
        cell.push_str(&rest[..pad]);
        match cell_placeholder(label, token, tokens.get(at + 1).copied()) {
            Some(reading) => {
                read = true;
                cell.push_str(reading);
            }
            None => cell.push_str(token),
        }
        rest = &rest[pad + token.len()..];
    }
    cell.push_str(rest);
    match (read, RIGHT_FLUSHED.contains(&label)) {
        (false, _) => cell,
        (true, true) => cell.trim_start().to_string(),
        (true, false) => cell.trim_end().to_string(),
    }
}

/// The distinct badges a screen's service rows carry, deduped — the `State` column's own
/// cells, so a board that never left one state is visible as such.
fn badges(rows: &[&[String]], spans: &[(String, (usize, usize))]) -> Vec<String> {
    let mut seen: Vec<String> = rows
        .iter()
        .map(|row| cell_text(row, span_of(spans, "State")))
        .filter(|badge| !badge.is_empty())
        .collect();
    seen.sort();
    seen.dedup();
    seen
}

/// Whether any service row carries a `Next Run` countdown — the floor that keeps
/// [`column_cell`]'s edge claim from comparing two blank cells and calling them aligned.
/// [`DRIFT_SERVICES`] declares three `every 1h` services, so one is always counting down.
fn has_countdown(rows: &[&[String]], spans: &[(String, (usize, usize))]) -> bool {
    rows.iter()
        .any(|row| !cell_text(row, span_of(spans, "Next Run")).is_empty())
}

/// The one span of `label`, or a panic: every caller reads a label the comparison already
/// proved is on both screens.
fn span_of(spans: &[(String, (usize, usize))], label: &str) -> (usize, usize) {
    spans
        .iter()
        .find_map(|(name, span)| (name == label).then_some(*span))
        .unwrap_or_else(|| panic!("the column header has no `{label}` column: {spans:?}"))
}

/// Diff the terminal's overview against the plugin's, on the stable fields.
///
/// A `Result` rather than a wall of assertions, because the leg's negative arm has to be
/// able to *demand* a failure and read what it says. Every message carries both whole
/// screens: a drift that only names a cell is not diagnosable.
///
/// The order is the order a reader wants it in — the header, the load strip's identity, the
/// column header, every service row, the footer's hints — and the non-vacuity floors come
/// last, so an honest disagreement is always reported before "there was nothing on screen".
/// Which overview arm a [`drift`] comparison covers, and so which floor proves it covered it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arm {
    /// The boot view: every service its own row, no header, no connector.
    Flat,
    /// The `v` tree: headers over members, drawn with connectors.
    Grouped,
}

fn drift(top: &Screen, plugin: &Screen, arm: Arm) -> Result<(), String> {
    let both = format!(
        "\n\n--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
        top.render(),
        plugin.render()
    );

    let (top_head, plugin_head) = (header_shape(&top.grid[0]), header_shape(&plugin.grid[0]));
    if top_head != plugin_head {
        return Err(format!(
            "the header line differs:\n  afkd top: {top_head}\n  web_top:  {plugin_head}{both}"
        ));
    }

    // The load strip's *identity*, not its readings: the two trend lanes hold different
    // sample counts by construction — the terminal's ring is as old as the daemon, the
    // plugin's as old as the capture — so only the fact that both draw one is a claim.
    for (whose, screen) in [("afkd top", top), ("web_top", plugin)] {
        let strip = screen.row_text(1);
        if !strip.trim_start().starts_with("CPU") {
            return Err(format!(
                "{whose}'s load strip does not open with CPU: {strip:?}{both}"
            ));
        }
    }

    let (Some(top_header), Some(plugin_header)) = (top.column_header(), plugin.column_header())
    else {
        return Err(format!(
            "one of the two screens has no column header on it{both}"
        ));
    };
    if top_header != plugin_header {
        return Err(format!(
            "the column header differs:\n  afkd top: {top_header:?}\n  web_top:  {plugin_header:?}{both}"
        ));
    }
    let spans = column_spans(&top_header, usize::from(DRIFT_COLS));

    let (top_rows, plugin_rows) = (top.service_rows(), plugin.service_rows());
    if top_rows.len() != plugin_rows.len() {
        return Err(format!(
            "afkd top lists {} service rows, web_top {}{both}",
            top_rows.len(),
            plugin_rows.len()
        ));
    }
    for (at, (top_row, plugin_row)) in top_rows.iter().zip(&plugin_rows).enumerate() {
        for (label, span) in &spans {
            let (mine, theirs) = (
                column_cell(top_row, label, *span),
                column_cell(plugin_row, label, *span),
            );
            if mine != theirs {
                return Err(format!(
                    "service row {at}'s `{label}` cell differs:\n  afkd top: {mine:?}\n  web_top:  {theirs:?}{both}"
                ));
            }
        }
    }

    let (top_hints, plugin_hints) = (top.footer_hints(), plugin.footer_hints());
    if top_hints != plugin_hints {
        return Err(format!(
            "the footer's hint set differs:\n  afkd top: {top_hints:?}\n  web_top:  {plugin_hints:?}{both}"
        ));
    }

    // …and the floors, so a leg that captured an empty board cannot agree with an empty
    // renderer and call it parity.
    if top_rows.len() < row_floor(arm) {
        return Err(format!(
            "only {} service rows were on screen; the fixture ships {}{both}",
            top_rows.len(),
            row_floor(arm)
        ));
    }
    if badges(&top_rows, &spans).len() < BADGE_FLOOR {
        return Err(format!(
            "the board carried one badge; the fixture stops a service so it carries two{both}"
        ));
    }
    let connector = top_rows
        .iter()
        .any(|row| cell_text(row, span_of(&spans, "Service")).contains('├'));
    if arm == Arm::Grouped && !connector {
        return Err(format!(
            "no group connector was on screen, so the grouped tree was never compared{both}"
        ));
    }
    if arm == Arm::Flat && connector {
        return Err(format!(
            "a group connector was on screen, so the flat arm was never compared{both}"
        ));
    }
    if top_rows
        .iter()
        .any(|row| cell_text(row, span_of(&spans, "Service")).contains(STALE_MARKER))
    {
        return Err(format!(
            "a {STALE_MARKER} stale marker was on screen, but the fixture holds no run across a reload{both}"
        ));
    }
    if !top_rows
        .iter()
        .any(|row| cell_text(row, span_of(&spans, "Service")).contains(STOPPED_MARK))
    {
        return Err(format!(
            "no {STOPPED_MARK} stopped mark was on screen, so a switched-off service's row was never compared{both}"
        ));
    }
    if !has_countdown(&top_rows, &spans) {
        return Err(format!(
            "no `Next Run` countdown was on screen, so its right edge was never compared{both}"
        ));
    }
    if top_hints.len() < FOOTER_HINT_FLOOR {
        return Err(format!(
            "only {} footer hints were on screen{both}",
            top_hints.len()
        ));
    }
    Ok(())
}

/// The overview with an activity peek open, compared cell for cell: the column header, then
/// every list row — a service row column by column through [`column_cell`], as [`drift`]
/// compares the overview's, and the peek's own lines whole, since a peek line is laid across
/// every column — and the footer's hint set. Floored on a real peek line being on screen, so
/// a peek that never opened cannot agree with one that never rendered.
fn peek_drift(top: &Screen, plugin: &Screen) -> Result<(), String> {
    let both = format!(
        "\n\n--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
        top.render(),
        plugin.render()
    );
    let (Some(top_header), Some(plugin_header)) = (top.column_header(), plugin.column_header())
    else {
        return Err(format!(
            "one of the two screens has no column header on it{both}"
        ));
    };
    if top_header != plugin_header {
        return Err(format!(
            "the column header differs:\n  afkd top: {top_header:?}\n  web_top:  {plugin_header:?}{both}"
        ));
    }
    let spans = column_spans(&top_header, usize::from(DRIFT_COLS));
    let (top_rows, plugin_rows) = (top.service_rows(), plugin.service_rows());
    if top_rows.len() != plugin_rows.len() {
        return Err(format!(
            "afkd top lists {} rows under its header, web_top {}{both}",
            top_rows.len(),
            plugin_rows.len()
        ));
    }
    let whole = (0, usize::from(DRIFT_COLS));
    for (at, (top_row, plugin_row)) in top_rows.iter().zip(&plugin_rows).enumerate() {
        let (mine, theirs) = (cell_text(top_row, whole), cell_text(plugin_row, whole));
        if mine.contains('▏') || theirs.contains('▏') {
            if mine != theirs {
                return Err(format!(
                    "row {at} under the header differs:\n  afkd top: {mine:?}\n  web_top:  {theirs:?}{both}"
                ));
            }
            continue;
        }
        for (label, span) in &spans {
            let (mine, theirs) = (
                column_cell(top_row, label, *span),
                column_cell(plugin_row, label, *span),
            );
            if mine != theirs {
                return Err(format!(
                    "row {at}'s `{label}` cell differs:\n  afkd top: {mine:?}\n  web_top:  {theirs:?}{both}"
                ));
            }
        }
    }
    if !top_rows
        .iter()
        .any(|row| cell_text(row, whole).contains('▏'))
    {
        return Err(format!(
            "no peek line was on screen, so the peek was never compared{both}"
        ));
    }
    let (top_hints, plugin_hints) = (top.footer_hints(), plugin.footer_hints());
    if top_hints != plugin_hints {
        return Err(format!(
            "the footer's hint set differs:\n  afkd top: {top_hints:?}\n  web_top:  {plugin_hints:?}{both}"
        ));
    }
    Ok(())
}

/// A [`Screen`] of `lines`, one grid cell per `char` and each row padded with blanks out to
/// [`DRIFT_COLS`]: enough for ASCII and `▏`, which are both one cell wide.
fn screen_of(lines: &[String]) -> Screen {
    let grid = lines
        .iter()
        .map(|line| {
            let mut row: Vec<String> = line.chars().map(String::from).collect();
            row.resize(usize::from(DRIFT_COLS), " ".to_string());
            row
        })
        .collect();
    Screen { grid }
}

/// A peek view whose one service row reads `state` and `age`, under the column header and
/// over a peek line that reads `peek`, the list's blank end and a two-hint footer. The age is
/// flushed right in its column, as `layout::Column::align` lays it.
fn peek_screen(state: &str, age: &str, peek: &str) -> Screen {
    screen_of(&[
        format!(
            "{:<14}{:<9}{:<11}{:<15}{}",
            "Service", "State", "Trigger", AGE_COLUMN, "Next Run"
        ),
        format!(
            "{:<14}{state:<9}{:<11}{age:>13}  {}",
            "ops.kanshi", "Manual", "<t>"
        ),
        format!("  ▏ {peek}"),
        String::new(),
        "q Quit  ? Help".to_string(),
    ])
}

#[test]
fn a_last_activity_cell_reading_now_is_an_age_and_an_empty_one_still_differs() {
    let age = |screen: &Screen| {
        let spans = column_spans(&screen.column_header().unwrap(), usize::from(DRIFT_COLS));
        column_cell(&screen.grid[1], AGE_COLUMN, span_of(&spans, AGE_COLUMN))
    };
    let (one_second, now) = (
        peek_screen("Idle", "1s", "line one"),
        peek_screen("Idle", "now", "line one"),
    );
    assert_eq!(
        peek_drift(&one_second, &now),
        Ok(()),
        "`now` and `1s` are one reading"
    );
    assert_eq!(
        age(&one_second),
        age(&now),
        "the overview's compare reads them alike"
    );

    // A cell empty on one surface and filled on the other is a real divergence, either way round.
    let empty = peek_screen("Idle", "", "line one");
    for (top, plugin) in [(&one_second, &empty), (&empty, &now)] {
        let drift = peek_drift(top, plugin).expect_err("an empty age against a filled one");
        assert!(
            drift.starts_with("row 0's `Last Activity` cell differs"),
            "{drift}"
        );
        assert_ne!(
            age(top),
            age(plugin),
            "the overview's compare tells them apart"
        );
    }

    // `now` is a reading only in the age column: in another cell or on a peek line it is a word.
    let drift = peek_drift(
        &peek_screen("1s", "1s", "line one"),
        &peek_screen("now", "1s", "line one"),
    )
    .expect_err("`now` in the State column");
    assert!(drift.starts_with("row 0's `State` cell differs"), "{drift}");
    let drift = peek_drift(
        &peek_screen("Idle", "1s", "1s"),
        &peek_screen("Idle", "1s", "now"),
    )
    .expect_err("`now` on a peek line");
    assert!(
        drift.starts_with("row 1 under the header differs"),
        "{drift}"
    );
}

/// Poll the terminal until its screen holds everything the comparison needs to mean
/// something — the fixture's rows, both badges, the footer's every hint — and hand that screen
/// back. Gives up at [`BUDGET`] with the screen printed.
///
/// Read through the very readers [`drift`] compares with, and against the very floors it
/// closes on, so this waits for the *thing being asserted* rather than for a string. A
/// half-painted frame, or a flash sitting over a hint row, fails **here** with the terminal's
/// own screen to look at; nothing about the terminal's wording is pinned on the way.
fn settled_terminal(tui: &CapturedTui, arm: Arm) -> Screen {
    settled(tui, "a board worth comparing", |screen| {
        board_settled(screen, arm)
    })
}

/// The row floor of `arm`: the grouped tree lists the fixture's services and the `ops` header
/// over two of them, the flat arm the services alone.
fn row_floor(arm: Arm) -> usize {
    match arm {
        Arm::Grouped => SERVICE_ROW_FLOOR,
        Arm::Flat => FLAT_ROW_FLOOR,
    }
}

/// [`settled_terminal`]'s condition on its own, so a leg that waits on the board **and**
/// something more can wait on the conjunction rather than on two screens in turn.
fn board_settled(screen: &Screen, arm: Arm) -> bool {
    let rows = screen.service_rows();
    screen.column_header().is_some_and(|header| {
        let spans = column_spans(&header, usize::from(DRIFT_COLS));
        rows.len() >= row_floor(arm)
            && badges(&rows, &spans).len() >= BADGE_FLOOR
            && has_countdown(&rows, &spans)
    }) && screen.footer_hints().len() >= FOOTER_HINT_FLOOR
        // The load strip is drawn only once a `host_load` sample has landed, a
        // second after the attach — so it is waited for as ink on its row rather
        // than asserted as a string here, and [`drift`] says what that ink has to be.
        && !screen.row_text(1).trim().is_empty()
}

/// The terminal's screen, read row by row, and whether it is **steady**: the same grid as
/// `previous`, the read before it, which this read then replaces. [`CapturedTui::row_grid`] locks the parser one row at a
/// time, so a single read can straddle a repaint and hold rows of two frames; two reads that
/// agree hold one. A 24-bit frame spends several times the bytes of a 16-colour one, which
/// widens that window.
fn read_screen(tui: &CapturedTui, previous: &mut Option<Vec<Vec<String>>>) -> (Screen, bool) {
    let grid: Vec<Vec<String>> = (0..DRIFT_ROWS).map(|row| tui.row_grid(row)).collect();
    let steady = previous.as_ref() == Some(&grid);
    *previous = Some(grid.clone());
    (Screen { grid }, steady)
}

/// Poll the terminal until `ready` holds for a steady screen ([`read_screen`]) and hand that
/// screen back, or give up at [`BUDGET`] with the screen printed and `what` it was waiting for
/// named.
fn settled(tui: &CapturedTui, what: &str, ready: impl Fn(&Screen) -> bool) -> Screen {
    let deadline = Instant::now() + BUDGET;
    let mut previous = None;
    loop {
        let (screen, steady) = read_screen(tui, &mut previous);
        if steady && ready(&screen) {
            return screen;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal never settled onto {what}:\n{}",
            screen.render()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The node driver that renders a captured JSONL through the plugin's own modules.
fn screen_driver() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/web_top_screen.mjs"
    ))
}

/// Render `frames` through the plugin tree at `plugin`, on the grid the terminal was
/// captured on, and read the driver's column-faithful output back as a [`Screen`].
///
/// `plugin` is a parameter rather than [`plugin_root`] so the negative arm can point this at
/// a mutated copy without touching the shipped tree.
fn render_through_plugin(plugin: &Path, frames: &Path, version: &str, keys: &str) -> Screen {
    drive_plugin(plugin, frames, version, keys, None)
}

/// [`render_through_plugin`], keeping the command bodies `keys` would post: the driver writes
/// them to a file beside `frames`, one JSON line each, and they come back decoded.
fn press_through_plugin(
    plugin: &Path,
    frames: &Path,
    version: &str,
    keys: &str,
) -> (Screen, Vec<serde_json::Value>) {
    let path = frames.with_extension("commands.jsonl");
    let screen = drive_plugin(plugin, frames, version, keys, Some(&path));
    let commands = std::fs::read_to_string(&path)
        .expect("the driver wrote the commands it was asked for")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a command body is JSON"))
        .collect();
    (screen, commands)
}

/// The one `node` run behind both: the screen, and the commands written to `commands` if named.
fn drive_plugin(
    plugin: &Path,
    frames: &Path,
    version: &str,
    keys: &str,
    commands: Option<&Path>,
) -> Screen {
    let mut node = Command::new("node");
    node.arg(screen_driver())
        .args(["--plugin", &plugin.display().to_string()])
        .args(["--frames", &frames.display().to_string()])
        .args(["--cols", &DRIFT_COLS.to_string()])
        .args(["--rows", &DRIFT_ROWS.to_string()])
        .args(["--version", version])
        .args(["--keys", keys]);
    if let Some(path) = commands {
        node.args(["--commands", &path.display().to_string()]);
    }
    let out = node.output().expect("run the plugin's renderer under node");
    assert!(
        out.status.success(),
        "the plugin's renderer is red:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("the driver writes UTF-8");
    let grid: Vec<Vec<String>> = text
        .lines()
        .map(|line| line.split('\u{1f}').map(str::to_string).collect())
        .collect();
    assert_eq!(
        grid.len(),
        usize::from(DRIFT_ROWS),
        "the renderer laid out {} rows, not {DRIFT_ROWS}",
        grid.len()
    );
    Screen { grid }
}

/// `layout::Mark::glyph`'s stopped mark, the one-cell `▫` a switched-off service opens on at
/// 24-bit, the depth every leg's terminal runs at ([`TOP_TERM_ENV`]).
const STOPPED_MARK: &str = "\u{25AB}";

/// Every variation-selector glyph afkd top's source (`crates/tui/src`) or web_top's
/// (`@afkd/web_top/*.mjs`) spells, by name — the set
/// `every_variation_selector_glyph_measures_alike_in_afkd_top_and_web_top` checks.
const VARIATION_GLYPHS: [&str; 15] = [
    "\u{21BB}\u{FE0E}",
    "\u{2225}\u{FE0E}",
    "\u{2298}\u{FE0E}",
    "\u{22EF}\u{FE0E}",
    "\u{23CF}\u{FE0E}",
    "\u{23F1}\u{FE0E}",
    "\u{25AA}\u{FE0F}",
    "\u{2605}\u{FE0F}",
    "\u{2691}\u{FE0E}",
    "\u{2699}\u{FE0E}",
    "\u{2699}\u{FE0F}",
    "\u{270E}\u{FE0E}",
    "\u{2713}\u{FE0E}",
    "\u{2717}\u{FE0E}",
    STALE_MARKER,
];

/// `text` with every `\u{HEX}` (Rust and javascript) and `\uHHHH` (javascript) escape decoded
/// to its char, everything else left alone — so a glyph spelled as an escape and one spelled
/// literally scan the same.
fn decode_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\\u") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 2..];
        let (hex, used) = match tail.strip_prefix('{') {
            Some(braced) => match braced.find('}') {
                Some(end) => (&braced[..end], end + 2),
                None => ("", 0),
            },
            None => (tail.get(..4).unwrap_or(""), 4),
        };
        match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
            Some(ch) => {
                out.push(ch);
                rest = &tail[used..];
            }
            None => {
                out.push_str("\\u");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Every variation-selector glyph `text` spells: a non-ASCII char followed by U+FE0E or
/// U+FE0F, after [`decode_escapes`]. The ASCII-base exclusion drops the spellings of a bare
/// selector — `'\u{FE0F}'`, `.contains('\u{FE0F}')`, a javascript `"\u{FE0F}"`.
fn variation_glyphs(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = decode_escapes(text).chars().collect();
    chars
        .windows(2)
        .filter(|pair| !pair[0].is_ascii() && matches!(pair[1], '\u{FE0E}' | '\u{FE0F}'))
        .map(|pair| pair.iter().collect())
        .collect()
}

/// [`variation_glyphs`] over every `.ext` file under `dir`, into subdirectories when
/// `recurse`.
fn source_glyphs(dir: &Path, ext: &str, recurse: bool) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            if recurse {
                found.extend(source_glyphs(&path, ext, recurse));
            }
        } else if path.extension().is_some_and(|e| e == ext) {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            found.extend(variation_glyphs(&text));
        }
    }
    found
}

/// A glyph as its code points, `U+25AA U+FE0F` — a selector is invisible in a failure message.
fn code_points(glyph: &str) -> String {
    glyph
        .chars()
        .map(|c| format!("U+{:04X}", u32::from(c)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every version of `name` a `Cargo.lock` resolves, in the order it lists them.
fn locked_versions(lock: &Path, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(lock)
        .unwrap_or_else(|err| panic!("the lockfile at {}: {err}", lock.display()));
    let wanted = format!("name = \"{name}\"");
    let lines: Vec<&str> = text.lines().collect();
    lines
        .windows(2)
        .filter(|pair| pair[0] == wanted)
        .filter_map(|pair| pair[1].strip_prefix("version = "))
        .map(|version| version.trim_matches('"').to_string())
        .collect()
}

#[test]
fn the_unicode_width_measured_here_is_afkd_tops() {
    // Every width-parity leg reads the terminal's side off this crate's own `unicode-width`,
    // which stands in for the one afkd top links only while the two lockfiles resolve the
    // same version of it. afkd's crates ask for `0.2`, so the 0.2 line is what has to agree.
    let Some(afkd) = afkd_src() else {
        eprintln!("SKIP: AFKD_SRC names no afkd checkout, and the other lockfile is afkd's");
        return;
    };
    let on_the_line = |versions: Vec<String>| -> Vec<String> {
        versions
            .into_iter()
            .filter(|v| v.starts_with("0.2."))
            .collect()
    };
    let ours = on_the_line(locked_versions(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.lock"),
        "unicode-width",
    ));
    let theirs = on_the_line(locked_versions(&afkd.join("Cargo.lock"), "unicode-width"));
    assert!(
        !theirs.is_empty(),
        "afkd's lockfile resolves no unicode-width 0.2"
    );
    assert_eq!(
        ours, theirs,
        "this crate measures with a different unicode-width than afkd top links; pin it with \
         `cargo update -p unicode-width --precise {}`",
        theirs[0]
    );
}

#[test]
fn every_variation_selector_glyph_measures_alike_in_afkd_top_and_web_top() {
    // One glyph, one width: a variation-selector glyph the two dashboards measure apart pads
    // its row apart, and every later column on it moves (B6D5ahX2). The terminal's reading is
    // `unicode-width`'s — `layout.rs` budgets with it, `shell::pin_wide_glyph_widths` reads
    // ratatui's `cell_width()`, which is `unicode-width` too, and afkd's lockfile resolves
    // one version for all three — the version this crate measures with, held to that lock by
    // `the_unicode_width_measured_here_is_afkd_tops`. The plugin's is `layout.mjs`'s own
    // `textWidth`, run under node.
    // Both are measured here; no width is written down.
    if !node_available() {
        eprintln!(
            "skipping the variation-glyph parity test: node is not on PATH, and web_top's \
             `textWidth` is javascript"
        );
        return;
    }
    let Some(afkd) = afkd_src() else {
        eprintln!(
            "skipping the variation-glyph parity test: AFKD_SRC names no afkd checkout, and \
             half the glyphs are spelled in its `crates/tui`"
        );
        return;
    };
    let tui = source_glyphs(&afkd.join("crates/tui/src"), "rs", true);
    let web = source_glyphs(&plugin_root(), "mjs", false);
    // The stale marker is the one VS16 glyph afkd top draws on a service row, so it has to be
    // spelled on both sides. The rest may be one side's alone: `▪️`, `★️` and `⚙️` are spelled
    // only by web_top's own suites, and are measured here all the same.
    assert!(
        tui.contains(STALE_MARKER) && web.contains(STALE_MARKER),
        "{STALE_MARKER} ({}) is spelled in both trees, so both measure it; the scan found it in \
         crates/tui: {}, web_top: {}",
        code_points(STALE_MARKER),
        tui.contains(STALE_MARKER),
        web.contains(STALE_MARKER)
    );

    let named: BTreeSet<String> = VARIATION_GLYPHS.iter().map(|g| (*g).to_string()).collect();
    let scanned: BTreeSet<String> = tui.union(&web).cloned().collect();
    if scanned != named {
        let side = |g: &str| match (tui.contains(g), web.contains(g)) {
            (true, true) => "both",
            (true, false) => "crates/tui",
            (false, true) => "web_top",
            (false, false) => "neither",
        };
        let added: Vec<String> = scanned
            .difference(&named)
            .map(|g| format!("{g} ({}, {})", code_points(g), side(g)))
            .collect();
        let gone: Vec<String> = named
            .difference(&scanned)
            .map(|g| format!("{g} ({})", code_points(g)))
            .collect();
        panic!(
            "the variation-selector glyphs the two dashboards spell are not VARIATION_GLYPHS: \
             new {added:?}, no longer spelled {gone:?}. A new glyph goes into \
             VARIATION_GLYPHS, and this test then measures it on both sides"
        );
    }

    let out = Command::new("node")
        .args(["--input-type=module", "-e"])
        .arg(
            "const { pathToFileURL } = await import(\"node:url\"); \
             const { textWidth } = await import(pathToFileURL(process.argv[1]).href); \
             console.log(JSON.stringify(JSON.parse(process.argv[2]).map(textWidth)));",
        )
        .arg(plugin_root().join("layout.mjs"))
        .arg(serde_json::to_string(&VARIATION_GLYPHS).expect("the glyphs as JSON"))
        .output()
        .expect("run web_top's textWidth under node");
    assert!(
        out.status.success(),
        "web_top's textWidth is red:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let widths: Vec<usize> =
        serde_json::from_slice(&out.stdout).expect("textWidth's widths as a JSON array");
    assert_eq!(
        widths.len(),
        VARIATION_GLYPHS.len(),
        "textWidth measured {widths:?}, one per glyph"
    );

    let mismatches: Vec<String> = VARIATION_GLYPHS
        .iter()
        .zip(&widths)
        .filter_map(|(glyph, web_top)| {
            let afkd_top = unicode_width::UnicodeWidthStr::width(*glyph);
            (afkd_top != *web_top).then(|| {
                format!(
                    "{glyph} ({}): afkd top {afkd_top}, web_top {web_top}",
                    code_points(glyph)
                )
            })
        })
        .collect();
    let checked: Vec<String> = VARIATION_GLYPHS
        .iter()
        .map(|g| format!("{g} ({})", code_points(g)))
        .collect();
    assert!(
        mismatches.is_empty(),
        "the two dashboards measure these variation-selector glyphs apart: {mismatches:#?}\n\
         checked: {checked:?}"
    );
}

/// Unicode's list of emoji presentation sequences, vendored verbatim at the version
/// `unicode-width` was generated from — the file its `starts_emoji_presentation_seq` table
/// and `layout.mjs`'s `EMOJI_PRESENTATION_BASES` are both built off.
fn emoji_variation_sequences() -> String {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/emoji-variation-sequences.txt");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The bases `text` lists as starting an emoji presentation sequence: every `<base> FE0F ;
/// emoji style` line, read by the rule `unicode-width`'s own `scripts/unicode.py` applies.
fn emoji_presentation_bases(text: &str) -> BTreeSet<u32> {
    text.lines()
        .filter_map(|line| {
            let (sequence, style) = line.split_once(';')?;
            let mut points = sequence.split_whitespace();
            let base = u32::from_str_radix(points.next()?, 16).ok()?;
            (points.next() == Some("FE0F")
                && points.next().is_none()
                && style.trim_start().starts_with("emoji style"))
            .then_some(base)
        })
        .collect()
}

#[test]
fn every_emoji_presentation_base_measures_alike_in_afkd_top_and_web_top() {
    // A VS16 widens a cluster only on a base that starts an emoji presentation sequence;
    // anywhere else `unicode-width` ignores the selector and the base's own width stands, so
    // `★️` is one cell in afkd top (FdK5ONtJ). Every scalar in planes 0 and 1 — every listed
    // base is among them — is measured bare and with VS16 appended, by `unicode-width` and by
    // `layout.mjs`'s `textWidth` under node. Both are measured here; no width is written down.
    if !node_available() {
        eprintln!(
            "skipping the emoji-presentation parity test: node is not on PATH, and web_top's \
             `textWidth` is javascript"
        );
        return;
    }
    let file = emoji_variation_sequences();
    assert!(
        file.lines().any(|line| line.trim() == "# Version: 17.0")
            && unicode_width::UNICODE_VERSION == (17, 0, 0),
        "the vendored emoji-variation-sequences.txt is Unicode 17.0 and unicode-width is built \
         from {:?}: a unicode-width bump needs the file re-vendored at the crate's Unicode \
         version and `layout.mjs`'s EMOJI_PRESENTATION_BASES regenerated from it",
        unicode_width::UNICODE_VERSION
    );
    let listed = emoji_presentation_bases(&file);
    // The card's four unlisted bases — `★` `●` `✓` `a` — and one listed one, so a parser
    // that read nothing, or everything, fails here rather than checking an empty list.
    const UNLISTED: [u32; 4] = [0x2605, 0x25CF, 0x2713, 0x61];
    assert!(
        listed.len() >= 300
            && listed.contains(&0x25AA)
            && UNLISTED.iter().all(|cp| !listed.contains(cp)),
        "the file lists {} emoji presentation bases, with U+25AA among them and none of \
         {UNLISTED:x?}",
        listed.len()
    );

    // Every scalar from the space up, less the C1 controls and the surrogates; generated on
    // both sides rather than passed, so nothing crosses argv.
    let scalars = || {
        (0x20..=0x1FFFF)
            .filter(|cp| !(0x7F..=0x9F).contains(cp))
            .filter_map(char::from_u32)
    };
    let out = Command::new("node")
        .args(["--input-type=module", "-e"])
        .arg(
            "const { pathToFileURL } = await import(\"node:url\"); \
             const { textWidth } = await import(pathToFileURL(process.argv[1]).href); \
             const out = []; \
             for (let cp = 0x20; cp <= 0x1ffff; cp++) { \
               if ((cp >= 0x7f && cp <= 0x9f) || (cp >= 0xd800 && cp <= 0xdfff)) continue; \
               const c = String.fromCodePoint(cp); \
               out.push([cp, textWidth(c), textWidth(c + \"\\u{FE0F}\")]); \
             } \
             console.log(JSON.stringify(out));",
        )
        .arg(plugin_root().join("layout.mjs"))
        .output()
        .expect("run web_top's textWidth under node");
    assert!(
        out.status.success(),
        "web_top's textWidth is red:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let measured: Vec<(u32, usize, usize)> =
        serde_json::from_slice(&out.stdout).expect("textWidth's widths as a JSON array");
    assert_eq!(
        measured.len(),
        scalars().count(),
        "textWidth measured one bare and one VS16 width per scalar"
    );

    let (mut mismatches, mut unlisted_checked, mut unlisted_seen) =
        (Vec::new(), 0usize, BTreeSet::new());
    for &(cp, web_bare, web_vs16) in &measured {
        let base = char::from_u32(cp).expect("node measured a scalar");
        let glyph = format!("{base}\u{FE0F}");
        let top_bare = unicode_width::UnicodeWidthStr::width(base.to_string().as_str());
        let top_vs16 = unicode_width::UnicodeWidthStr::width(glyph.as_str());
        if listed.contains(&cp) {
            // `top_vs16 == 2` holds the vendored file to the crate's own list.
            if top_vs16 != 2 || web_vs16 != top_vs16 {
                mismatches.push(format!(
                    "{glyph} ({}, listed): afkd top {top_vs16}, web_top {web_vs16}",
                    code_points(&glyph)
                ));
            }
        } else if top_bare == web_bare && top_bare != 0 {
            // A base the two already measure apart (`⌚`: web_top 1, afkd top 2) or a
            // zero-width one (a mark, with VS16 after it) is a gap in the base widths, not in
            // the selector's, and outside this card.
            unlisted_checked += 1;
            if UNLISTED.contains(&cp) {
                unlisted_seen.insert(cp);
            }
            if web_vs16 != top_vs16 {
                mismatches.push(format!(
                    "{glyph} ({}): afkd top {top_vs16}, web_top {web_vs16}",
                    code_points(&glyph)
                ));
            }
        }
    }
    assert!(
        unlisted_checked >= 100_000 && unlisted_seen == BTreeSet::from(UNLISTED),
        "the sweep checked {unlisted_checked} unlisted bases, among them {unlisted_seen:x?} of \
         the card's {UNLISTED:x?}"
    );
    assert!(
        mismatches.is_empty(),
        "the two dashboards measure {} VS16 clusters apart, the first 20: {:#?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(20)]
    );
}

#[test]
fn the_plugins_overview_matches_afkd_tops_own_screen() {
    // The card's point. The relay's page re-derives `afkd top`'s board in its own javascript
    // — the layout is crate-internal and afkd's crates are unpublished — so nothing but this
    // leg holds the two together, and the day a badge, a column or a footer hint moves in
    // `crates/tui/` the plugin would go on painting yesterday's dashboard in silence. The
    // plugin's own `node --test` goldens only prove it agrees with itself.
    //
    // The scope is the **overview**, in both of its arms: the flat boot view both surfaces
    // open on, then the grouped tree `v` brings both onto. The `Queues` section and the info
    // page diverge from the terminal on purpose and say so in the plugin's own source
    // (`layout.mjs`'s lane priority, its two-column info grid); the run view has its own
    // drift leg (`the_plugins_run_view_matches_afkd_tops_own_screen`), and the other two are
    // held to [`LEDGER`] by `web_tops_divergences_from_afkd_top_are_exactly_the_ledgers`,
    // which keeps them from growing a third.
    if !python3_available() {
        eprintln!("skipping the drift leg: python3 is not on PATH, and the relay that carries the frames is python");
        return;
    }
    if !node_available() {
        eprintln!(
            "skipping the drift leg: node is not on PATH, and the plugin's renderer is javascript"
        );
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&DRIFT_SERVICES, "listen \"127.0.0.1:0\"\n");
    let scratch = TempDir::new().expect("a tempdir for the capture");

    // Reload `ops.backup` onto a changed step before anything attaches. It is idle, so afkd
    // re-arms it on its new config at once and reports nothing stale; a busy one would keep
    // its run and restart on the new config after it.
    std::fs::write(
        config_dir(dir.path()).join("ops").join("ops.afk"),
        restaged_ops(),
    )
    .expect("write the restaged ops package");
    let reloaded = run_subcommand_args(dir.path(), &["reload"]);
    assert!(
        reloaded.status.success(),
        "`afk reload` over the restaged package: {}{}",
        String::from_utf8_lossy(&reloaded.stdout),
        String::from_utf8_lossy(&reloaded.stderr)
    );

    // One stream serves all three duties — the snapshot, the stop's own events, and the
    // capture the renderer folds — which is why the order below is fixed: the snapshot lands
    // before the stop, so the fold reaches the same stopped board the terminal's own later
    // attach starts from. The reload landed before either attach, so both surfaces read the
    // re-armed service off a snapshot. It is also the page's real input (the relay forwards every wire
    // frame verbatim), so the renderer is fed exactly what a browser gets.
    let mut sse = Sse::admitted(port);
    let (id, welcome) = sse.handshake_with_welcome();
    let version = welcome["daemon"]
        .as_str()
        .unwrap_or_else(|| panic!("the welcome names the daemon's version: {welcome}"))
        .to_string();

    let mut frames: Vec<String> = Vec::new();
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {frames:?}"
    );
    // Name a reload that staged the service rather than adopting it at its cause, rather than
    // as a cobweb `drift` closes on.
    let snapshot: serde_json::Value =
        serde_json::from_str(frames.last().expect("the snapshot frame")).expect("JSON");
    assert!(
        snapshot["services"]
            .as_array()
            .is_some_and(|services| services
                .iter()
                .any(|s| s["name"] == RELOADED && s["state"] == "armed" && s["stale"] == false)),
        "the reload left {RELOADED} anything but armed on its new config; the snapshot carried {snapshot}"
    );
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id, "command": "stop", "service": STOPPED}),
    );
    assert_eq!(status, 200, "POST /command stop: {body}");
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["event"] == "service_paused"
            && f["service"] == STOPPED
            && f["paused"] == true),
        "the stop never settled on the stream; it carried {frames:?}"
    );

    let tui = spawn_captured_sized(dir.path(), &["top"], &TOP_TERM_ENV, DRIFT_COLS, DRIFT_ROWS);
    // `afkd top` boots **flat**, and so does the plugin: that arm is caught first, verified
    // rather than assumed, then `v` brings the terminal onto the grouped tree — verified too,
    // because the daemon holds the view state across attaches and a blind press would be a
    // coin flip against a home that had been driven before.
    tui.send(b"g");
    let flat = settled(&tui, "the flat arm", |screen| {
        board_settled(screen, Arm::Flat) && !screen.render().contains('├')
    });
    tui.send(b"v");
    if !tui.wait_until(Duration::from_secs(5), |s| s.contains('├')) {
        tui.send(b"v");
        assert!(
            tui.wait_until(BUDGET, |s| s.contains('├')),
            "two `v` presses and the terminal is still not on the grouped tree:\n{}",
            tui.screen()
        );
    }
    tui.send(b"g");
    let terminal = settled_terminal(&tui, Arm::Grouped);
    // …and the daemon's once-a-second host reading, so the renderer draws a load strip too:
    // the terminal's own ring is seeded from the same broadcast, and a capture that ended
    // before one arrived would leave the two screens disagreeing about a row neither is at
    // fault for.
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "host_load"),
        "no host reading crossed the stream; the capture carried {} frames",
        frames.len()
    );

    let capture = scratch.path().join("frames.jsonl");
    std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");
    // `g` on the plugin too: the cursor is style-only on both surfaces, but entering from
    // the same row is what keeps it that way if either ever grows a marker.
    let page_flat = render_through_plugin(&plugin_root(), &capture, &version, "g");
    if let Err(fault) = drift(&flat, &page_flat, Arm::Flat) {
        panic!("{fault}");
    }
    // The same keys the terminal took: `g`, `v`, then `g` onto the tree's first row.
    let page = render_through_plugin(&plugin_root(), &capture, &version, "gvg");
    if let Err(fault) = drift(&terminal, &page, Arm::Grouped) {
        panic!("{fault}");
    }

    // The negative arm, on the same capture: a column header renamed in a **copy** of the
    // plugin has to redden this leg, and the failure has to be readable. `Cadence` is the
    // same seven cells as `Trigger`, so the width shed is untouched and the label is the
    // only thing that moved.
    let mutated = TempDir::new().expect("a tempdir for the mutated copy");
    let copy = mutated.path().join("web_top");
    copy_tree(&plugin_root(), &copy);
    let layout = copy.join("layout.mjs");
    let before = std::fs::read_to_string(&layout).expect("the copy's layout module");
    const COLUMN: &str = r#"{ key: "trigger", label: "Trigger", align: "left" }"#;
    // An arm that mutated nothing would pass this whole block by comparing the shipped tree
    // against itself and calling the agreement a refusal, so the edit proves it landed —
    // once, in the declaration, and not in some doc comment quoting it.
    assert_eq!(
        before.matches(COLUMN).count(),
        1,
        "`layout.mjs` spells its `Trigger` column once; this arm's rewrite is no longer \
         aimed at the one declaration"
    );
    let renamed = before.replace(
        COLUMN,
        r#"{ key: "trigger", label: "Cadence", align: "left" }"#,
    );
    std::fs::write(&layout, &renamed).expect("write the mutated layout module");
    let drifted = render_through_plugin(&copy, &capture, &version, "gvg");
    let fault = drift(&terminal, &drifted, Arm::Grouped)
        .expect_err("a renamed column header is drift, and this leg has to say so");
    assert!(
        fault.contains("Trigger") && fault.contains("Cadence"),
        "the failure names the label that moved and what it moved to: {fault}"
    );
    assert!(
        fault.contains(&format!("--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---"))
            && fault.contains(&format!("--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---"))
            && fault.matches("kanshi").count() == 2,
        "the failure prints both screens, so a drift is diagnosable from the output alone: {fault}"
    );

    // The second arm: `Next Run` flushed **left** in a copy has to redden the leg too — the
    // one-cell short edge `column_cell` exists to see, which a trimmed comparison let through.
    const NEXT: &str = r#"{ key: "next", label: "Next Run", align: "right" }"#;
    assert_eq!(
        before.matches(NEXT).count(),
        1,
        "`layout.mjs` spells its `Next Run` column once; this arm's rewrite is no longer \
         aimed at the one declaration"
    );
    let flipped = before.replace(NEXT, r#"{ key: "next", label: "Next Run", align: "left" }"#);
    std::fs::write(&layout, &flipped).expect("write the mutated layout module");
    let misaligned = render_through_plugin(&copy, &capture, &version, "gvg");
    let fault = drift(&terminal, &misaligned, Arm::Grouped).expect_err(
        "a countdown one cell short of its header's edge is drift, and this leg has to say so",
    );
    assert!(
        fault.contains("`Next Run` cell differs"),
        "the failure names the column whose edge moved: {fault}"
    );
}

// --- the run view's own drift leg ------------------------------------------------------

/// The run view's fixed bands, the same four rows on both surfaces: the pinned list-row
/// header, a blank spacer, the shown pane's title, a blank spacer, then the body. The
/// terminal's come from `shell::split_geometry` over `TITLE_ROWS` and `PANE_TITLE_ROWS`
/// (both 2); the plugin's from `layout.mjs`'s `runFrame`, which pushes exactly those four
/// rows before its first body row.
const RUN_HEADER_ROW: usize = 0;
const PANE_TITLE_ROW: usize = 2;
const PANE_BODY_ROW: usize = 4;

/// `logview::render_line`'s lead-in: `stamp_hms`'s twelve columns plus the one space it
/// joins the message with. The terminal spends it on every log row and the plugin spends
/// none of it — the first of the three log divergences `plugins/@afkd/web_top/README.md`
/// already records — so [`run_drift`] matches it against its exact shape and accounts for
/// it, rather than stripping it.
const LOG_STAMP_W: usize = 13;

/// The widest log **message** [`DRIFT_SERVICES`] may print before the two panes stop
/// agreeing. The headroom is asymmetric and tighter than the screen: the terminal wraps
/// `stamp + " " + text` at `log_content_width(100)` = 99, leaving the text itself
/// `99 - LOG_STAMP_W` cells, while the plugin wraps the stamp-less text at `paneW` = 99. A
/// line between 87 and 99 cells therefore wraps on the terminal only. The fixture's `echo`
/// and `seq` output is sized against **this** number, not against `DRIFT_COLS`.
const LOG_MESSAGE_BUDGET: usize = DRIFT_COLS as usize - 1 - LOG_STAMP_W;

/// What has to be on the run view before agreeing with the renderer means anything, the
/// same discipline the overview leg's floors carry. The fixture's nested proc calls put four
/// nodes on the tree and the failed leaf's auto-expanded body six more under it; its output
/// plus the supervisor's own `[RUN]`/`[OK]`/`[ERR]` brackets fill the log. Both are floors,
/// so a step added to the fixture is not a reason to touch them.
const RUN_TREE_ROW_FLOOR: usize = 8;
const RUN_LOG_LINE_FLOOR: usize = 8;
/// Both panes' footers carry ten hints today; nine only ever under-counts.
const RUN_FOOTER_HINT_FLOOR: usize = 9;

/// Which pane the run view is showing, and so which body rule [`run_drift`] applies. The
/// two panes are two screens on both surfaces: each opens on the log (`model.rs` "o lands on
/// the log", `layout.test.mjs` "the run view opens on the log pane") and `Tab` swaps.
#[derive(Clone, Copy)]
enum RunPane {
    Log,
    Tree,
}

impl RunPane {
    /// The title this pane paints — the string [`settled_run`] waits for and [`run_drift`]
    /// compares verbatim. `Log · all` is the unscoped spelling both surfaces open on.
    fn title(self) -> &'static str {
        match self {
            RunPane::Log => "Log · all",
            RunPane::Tree => "Tree",
        }
    }
}

/// Whether `text` is `logview::render_line`'s lead-in — `HH:MM:SS.mmm` and the space that
/// joins it to the message, [`LOG_STAMP_W`] columns in all. Matched rather than consumed by
/// a wildcard, so a stamp that changed *shape* fails the leg instead of being absorbed by it.
fn is_stamp(text: &str) -> bool {
    let shape: Vec<char> = text.chars().collect();
    shape.len() == LOG_STAMP_W
        && shape.iter().enumerate().all(|(at, c)| match at {
            2 | 5 => *c == ':',
            8 => *c == '.',
            12 => *c == ' ',
            _ => c.is_ascii_digit(),
        })
}

/// Whether `text` is `logview::day_marker`'s `-- YYYY-MM-DD --` rollover row. The terminal
/// synthesizes one ahead of the first line and at every civil-day change; the plugin draws
/// none at all (the same recorded divergence the stamp belongs to).
fn is_day_marker(text: &str) -> bool {
    text.strip_prefix("-- ")
        .and_then(|rest| rest.strip_suffix(" --"))
        .is_some_and(|date| {
            date.len() == 10
                && date.chars().enumerate().all(|(at, c)| {
                    if at == 4 || at == 7 {
                        c == '-'
                    } else {
                        c.is_ascii_digit()
                    }
                })
        })
}

/// Diff the terminal's **run view** against the plugin's, on its stable parts: the pinned
/// header row's lead-in and cells, the shown pane's title, that pane's body, and the
/// footer's hint set.
///
/// [`drift`]'s twin in shape — a `Result`, so the negative arm can demand a failure and read
/// what it says, with both whole screens in every message — and its twin in tolerance, which
/// is still "normalise inside a span already pinned by column". What differs is where each
/// pin comes from, because the run view paints no column header of its own:
///
/// - the header row's comes from `spans`, the terminal's *overview* column ladder. The header
///   is the list's own row for the service through the shared `layout::service_row` seam, over
///   the columns `visible_columns(size.width)` sheds at the same terminal width, so the list's
///   spans read it. Its **lead-in**, which no span can see, gets a claim of its own first;
/// - a tree row's comes from the row itself: [`segments`] already hands back each segment's
///   start column, so a rail glyph lives in segment 0's text, a node's depth in the label
///   segment's start, and the right-flushed `N ln`/`TOOK`/status tail in its own columns.
///   [`normalise`] runs *inside* a segment's text and nowhere else;
/// - a log row's is the asserted [`LOG_STAMP_W`] offset, and the remainder is compared
///   **verbatim** — log text carries no live reading for `normalise` to have an opinion about.
fn run_drift(
    top: &Screen,
    plugin: &Screen,
    spans: &[(String, (usize, usize))],
    pane: RunPane,
) -> Result<(), String> {
    let both = format!(
        "\n\n--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
        top.render(),
        plugin.render()
    );

    // The header's lead-in, before any cell: an indent on one surface only is named as one
    // here, in its own sentence, before a cell comparison below reports it as a difference in
    // whichever cell it lands in.
    let (top_ink, plugin_ink) = (
        top.first_ink(RUN_HEADER_ROW),
        plugin.first_ink(RUN_HEADER_ROW),
    );
    if top_ink != plugin_ink {
        return Err(format!(
            "the run header's lead-in differs: afkd top's first ink is at column {top_ink:?}, web_top's at {plugin_ink:?}\n  afkd top: {:?}\n  web_top:  {:?}{both}",
            top.row_text(RUN_HEADER_ROW).trim_end(),
            plugin.row_text(RUN_HEADER_ROW).trim_end(),
        ));
    }
    for (label, span) in spans {
        let (mine, theirs) = (
            column_cell(&top.grid[RUN_HEADER_ROW], label, *span),
            column_cell(&plugin.grid[RUN_HEADER_ROW], label, *span),
        );
        if mine != theirs {
            return Err(format!(
                "the run header's `{label}` cell differs:\n  afkd top: {mine:?}\n  web_top:  {theirs:?}{both}"
            ));
        }
    }

    let (top_title, plugin_title) = (top.pane_title(), plugin.pane_title());
    if top_title != plugin_title {
        return Err(format!(
            "the pane title differs:\n  afkd top: {top_title:?}\n  web_top:  {plugin_title:?}{both}"
        ));
    }

    let (top_body, plugin_body) = (top.pane_body(), plugin.pane_body());
    // How many day markers the terminal drew, so the log arm's floor below can say the
    // markers were really matched rather than never encountered.
    let mut markers = 0usize;
    match pane {
        RunPane::Tree => {
            if top_body.len() != plugin_body.len() {
                return Err(format!(
                    "afkd top draws {} tree rows, web_top {}{both}",
                    top_body.len(),
                    plugin_body.len()
                ));
            }
            for (at, (top_row, plugin_row)) in top_body.iter().zip(&plugin_body).enumerate() {
                let (mine, theirs) = (segments(top_row), segments(plugin_row));
                if mine.len() != theirs.len() {
                    return Err(format!(
                        "tree row {at} splits into {} segments on afkd top and {} on web_top:\n  afkd top: {mine:?}\n  web_top:  {theirs:?}{both}",
                        mine.len(),
                        theirs.len()
                    ));
                }
                for (nth, ((mine_text, mine_at), (their_text, their_at))) in
                    mine.iter().zip(&theirs).enumerate()
                {
                    let (mine_text, their_text) = (normalise(mine_text), normalise(their_text));
                    if mine_text != their_text || mine_at != their_at {
                        return Err(format!(
                            "tree row {at}'s segment {nth} differs:\n  afkd top: ({mine_text:?}, {mine_at})\n  web_top:  ({their_text:?}, {their_at}){both}"
                        ));
                    }
                }
            }
        }
        RunPane::Log => {
            // The fixture's messages are sized under `LOG_MESSAGE_BUDGET` so neither pane
            // wraps, which is what keeps the second recorded log divergence — the plugin's
            // 2-cell continuation hang against the terminal's 13 — off this screen rather
            // than tolerated on it. Asserted first, because a wrap would otherwise surface
            // downstream as a stamp that would not parse or a pane one row too long.
            for (whose, rows, hang) in [
                ("afkd top", &top_body, "             "),
                ("web_top", &plugin_body, "  "),
            ] {
                if let Some(row) = rows
                    .iter()
                    .map(|row| row.concat())
                    .find(|text| text.starts_with(hang) && !text.trim().is_empty())
                {
                    return Err(format!(
                        "{whose} wrapped a log line — {:?} opens with its {}-cell continuation hang. The fixture's messages are sized against {LOG_MESSAGE_BUDGET} cells, the terminal's 99-column wrap less its {LOG_STAMP_W}-cell stamp{both}",
                        row.trim_end(),
                        hang.len()
                    ));
                }
            }
            let mut theirs = plugin_body.iter();
            for (at, row) in top_body.iter().enumerate() {
                let painted = row.concat();
                let painted = painted.trim_end();
                if is_day_marker(painted) {
                    markers += 1;
                    continue;
                }
                let Some(stamp) = painted.get(..LOG_STAMP_W).filter(|head| is_stamp(head)) else {
                    return Err(format!(
                        "afkd top's log row {at} does not open with `logview::render_line`'s `HH:MM:SS.mmm ` stamp: {painted:?}{both}"
                    ));
                };
                let Some(mine) = theirs.next() else {
                    return Err(format!(
                        "afkd top's log pane holds a line web_top's does not: {painted:?}{both}"
                    ));
                };
                let mine = mine.concat();
                let mine = mine.trim_end();
                if painted != format!("{stamp}{mine}").trim_end() {
                    return Err(format!(
                        "log line {at} differs:\n  afkd top: {painted:?}\n  web_top:  {mine:?} (under afkd top's {stamp:?}){both}"
                    ));
                }
            }
            if let Some(extra) = theirs.next() {
                return Err(format!(
                    "web_top's log pane holds a line afkd top's does not: {:?}{both}",
                    extra.concat().trim_end()
                ));
            }
        }
    }

    let (top_hints, plugin_hints) = (top.footer_hints(), plugin.footer_hints());
    if top_hints != plugin_hints {
        return Err(format!(
            "the run view's footer hint set differs:\n  afkd top: {top_hints:?}\n  web_top:  {plugin_hints:?}{both}"
        ));
    }

    // …and the floors, so an empty pane cannot agree with an empty renderer and call it
    // parity. Last, as [`drift`] does it, so an honest disagreement is always reported before
    // "there was nothing on screen".
    for (whose, screen) in [("afkd top", top), ("web_top", plugin)] {
        let gutter = screen.scrollbar_gutter();
        if !gutter.trim().is_empty() {
            return Err(format!(
                "{whose}'s pane overflowed its viewport — its scrollbar gutter reads {gutter:?}, so the footer reader can no longer find where the body stops{both}"
            ));
        }
        if !cell_text(&screen.grid[RUN_HEADER_ROW], span_of(spans, "Service")).contains("kanshi") {
            return Err(format!(
                "{whose}'s run header does not name the fired service, so the two cursors never landed on the same row{both}"
            ));
        }
    }
    match pane {
        RunPane::Tree => {
            if top_body.len() < RUN_TREE_ROW_FLOOR {
                return Err(format!(
                    "only {} tree rows were on screen; the fixture's run ships {RUN_TREE_ROW_FLOOR}{both}",
                    top_body.len()
                ));
            }
            let painted: String = top_body.iter().map(|row| row.concat()).collect();
            if !painted.contains('✓') || !painted.contains('✗') {
                return Err(format!(
                    "the tree carried one status glyph; the fixture's last step fails so it carries both a ✓ and a ✗{both}"
                ));
            }
            if !painted.contains("… ") {
                return Err(format!(
                    "no elision row was on screen, so the failed leaf's body never reached BODY_ELIDE{both}"
                ));
            }
            if !top_body
                .iter()
                .any(|row| segments(row).iter().any(|(_, at)| *at >= 3))
            {
                return Err(format!(
                    "every tree row's ink starts at column 0, so a flat tree would pass the depth claim vacuously; the fixture nests a proc call inside a proc call for exactly this{both}"
                ));
            }
        }
        RunPane::Log => {
            if top_body.len() < RUN_LOG_LINE_FLOOR {
                return Err(format!(
                    "only {} log rows were on screen; the fixture's run ships {RUN_LOG_LINE_FLOOR}{both}",
                    top_body.len()
                ));
            }
            if markers == 0 {
                return Err(format!(
                    "no `-- YYYY-MM-DD --` day marker was on screen, so the terminal's marker rows were never matched and skipping them proved nothing{both}"
                ));
            }
        }
    }
    if top_hints.len() < RUN_FOOTER_HINT_FLOOR {
        return Err(format!(
            "only {} footer hints were on the run view{both}",
            top_hints.len()
        ));
    }
    Ok(())
}

/// Poll the terminal until a steady screen ([`read_screen`]) is on `pane`'s run view with
/// something to compare — the pane's own title, a body under it, a header row with ink on it
/// and the whole footer — and hand that screen back. [`settled_terminal`]'s twin: read through the very readers [`run_drift`]
/// compares with, so a half-painted frame fails **here**, with the terminal's own screen to
/// look at, rather than downstream as a row the plugin is missing.
fn settled_run(tui: &CapturedTui, pane: RunPane) -> Screen {
    let deadline = Instant::now() + BUDGET;
    let mut previous = None;
    loop {
        let (screen, steady) = read_screen(tui, &mut previous);
        if steady
            && screen.pane_title() == pane.title()
            && !screen.pane_body().is_empty()
            && screen.first_ink(RUN_HEADER_ROW).is_some()
            && screen.footer_hints().len() >= RUN_FOOTER_HINT_FLOOR
        {
            return screen;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal never settled onto the run view's `{}` pane:\n{}",
            pane.title(),
            screen.render()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_plugins_run_view_matches_afkd_tops_own_screen() {
    // The overview leg's point, one surface further in. `e5ae8e76` shipped the run view in
    // the plugin — the trace tree and the log pane — and nothing but the plugin's own goldens
    // held it to `crates/tui/`'s until now, so a pane header, a rail glyph or a body-elision
    // rule could move in `treeview.rs`/`logview.rs` and the page would go on painting
    // yesterday's run in silence.
    //
    // The card named two known gaps and asked for a decision rather than a discovery. **Both
    // are closed in the plugin**, because in each case the deciding Rust says the plugin was
    // re-deriving something `afkd top` does not paint:
    //
    // 1. the log pane's title read `Log · all · 0-0/0` there and `Log · all` here.
    //    `crates/tui/src/logview.rs:39-42`, on the field the range comes from: *"The
    //    title-bar text: `afkd › N service · state · elapsed · start–end/total`. Retained on
    //    the neutral view … but the split pane renders a fixed `Log` label"*. The plugin had
    //    ported a retired title's payload; the scrollbar it already draws is the live answer
    //    to "where in the ring am I", so `paneTitleCells` dropped the range cell;
    // 2. the run title row carried the grouped list's two-space indent in the plugin and not
    //    in the terminal. `crates/tui/src/layout.rs:1410-1414`, on the shared row seam:
    //    *"`connector` is the tree-connector prefix the caller resolved (`└─ `/`├─ `, or `""`
    //    for the pinned header). Only the **grouped** tree supplies a non-empty one for a
    //    top-level row … in the flat overview the list row for a top-level service is
    //    *byte-identical* to the pinned header row"*. `runHeaderCells` already passed
    //    `prefix: ""` on purpose and `identityOf` was overriding it from `depth === 0`; the
    //    lead-in moved to `buildRows`' walk, the one place the tree is walked.
    //
    // Neither is absorbed by a widened normalisation. Gap 1 reddens a **verbatim** pane-title
    // compare; gap 2 reddens `Screen::first_ink`, a reader added for it because every other
    // reader in this file begins at the first ink and so cannot see a lead-in at all.
    if !python3_available() {
        eprintln!("skipping the run-view drift leg: python3 is not on PATH, and the relay that carries the frames is python");
        return;
    }
    if !node_available() {
        eprintln!("skipping the run-view drift leg: node is not on PATH, and the plugin's renderer is javascript");
        return;
    }
    let (_daemon, dir, port) = daemon_serving(&DRIFT_SERVICES, "listen \"127.0.0.1:0\"\n");
    let scratch = TempDir::new().expect("a tempdir for the capture");

    let mut sse = Sse::admitted(port);
    let (id, welcome) = sse.handshake_with_welcome();
    let version = welcome["daemon"]
        .as_str()
        .unwrap_or_else(|| panic!("the welcome names the daemon's version: {welcome}"))
        .to_string();
    let mut frames: Vec<String> = Vec::new();
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {frames:?}"
    );
    // The same stop the overview leg makes, for the same reason: [`settled_terminal`] waits
    // on a board carrying two distinct badges, and a fire leaves every row `Idle`.
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id, "command": "stop", "service": STOPPED}),
    );
    assert_eq!(status, 200, "POST /command stop: {body}");
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["event"] == "service_paused"
            && f["service"] == STOPPED
            && f["paused"] == true),
        "the stop never settled on the stream; it carried {frames:?}"
    );

    // The terminal attaches **before** the fire, deliberately: the control socket serves no
    // run history (the plugin's own backfill read, `a72fbdc7`, exists because of that), so a
    // run the terminal did not watch happen is a run it cannot open. Both surfaces therefore
    // read the same live frames, on the flat board both boot on — and the attach is waited
    // for as a painted board, because a fire posted before the terminal attached would reach
    // it only as a snapshot, with no failure in it.
    let tui = spawn_captured_sized(dir.path(), &["top"], &TOP_TERM_ENV, DRIFT_COLS, DRIFT_ROWS);
    tui.send(b"g");
    settled(&tui, "the attached board", |screen| {
        board_settled(screen, Arm::Flat)
    });

    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id, "command": "run", "service": BUSY}),
    );
    assert_eq!(status, 200, "POST /command fire: {body}");
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["event"] == "run_failed"
            && f["service"] == BUSY),
        "the fire never failed on the stream; it carried {frames:?}"
    );
    // The terminal is its own client, so its board folds the failure on its own clock: waited
    // for as the fired row's mark turning the alarm hue, or the capture below could beat it and
    // compare a board that has not failed yet against the plugin's that has.
    //
    // …and past the fired row's first countdown second: a capture in the very second the fire
    // ended reads a whole `1h` on one clock and `59m 59s` on the other, two shapes of one
    // instant that no normalisation can call the same.
    let terminal = settled(&tui, "the failed fire on the board", |screen| {
        board_settled(screen, Arm::Flat)
            && (0..DRIFT_ROWS).any(|at| {
                let row = screen.row_text(usize::from(at));
                row.contains(BUSY)
                    && row.contains("59m")
                    && screen.grid[usize::from(at)]
                        .iter()
                        .position(|cell| cell == "◇" || cell == "◆")
                        .is_some_and(|col| tui.fg(at, col) == ALARM)
            })
    });
    // The fire's own trailing frames, plus the daemon's once-a-second host reading: the
    // reporter emits `run_failed` before the root node's closing `trace` necessarily lands,
    // and a capture cut at the failure would leave the plugin's tree showing a running root
    // against the terminal's closed one. Taken *after* the terminal settled, so the capture
    // is never the older of the two.
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "host_load"),
        "no host reading crossed the stream; the capture carried {} frames",
        frames.len()
    );
    let capture = scratch.path().join("frames.jsonl");
    std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");

    // The cursor: counted on the terminal's own settled board and replayed on both surfaces,
    // so neither is told where the row is. The column ladder comes off that same board — the
    // run view paints no column header, and its pinned header is the list's row over the very
    // columns the list shed at this width.
    let header = terminal
        .column_header()
        .expect("the settled overview carries a column header");
    let spans = column_spans(&header, usize::from(DRIFT_COLS));
    let steps = terminal
        .service_rows()
        .iter()
        .position(|row| cell_text(row, span_of(&spans, "Service")).contains("kanshi"))
        .expect("the fired service is on the settled board");
    let keys = format!("g{}o", "j".repeat(steps));

    for key in keys.trim_start_matches('g').bytes() {
        tui.send(&[key]);
    }
    let top_log = settled_run(&tui, RunPane::Log);
    let plugin_log = render_through_plugin(&plugin_root(), &capture, &version, &keys);
    if let Err(fault) = run_drift(&top_log, &plugin_log, &spans, RunPane::Log) {
        panic!("{fault}");
    }

    // `Tab` swaps to the tree on both surfaces; the driver spells it `\t`.
    tui.send(b"\t");
    let top_tree = settled_run(&tui, RunPane::Tree);
    let tree_keys = format!("{keys}\t");
    let plugin_tree = render_through_plugin(&plugin_root(), &capture, &version, &tree_keys);
    if let Err(fault) = run_drift(&top_tree, &plugin_tree, &spans, RunPane::Tree) {
        panic!("{fault}");
    }

    // `o` backs out to the list and `Enter` opens the fired service's activity peek on both:
    // the run's active branch under its row, each line's rail on the list's right edge. The
    // driver spells `Enter` as a newline, and the terminal reads a carriage return as one.
    tui.send(b"o");
    tui.send(b"\r");
    let top_peek = settled(&tui, "the fired service's open peek", |screen| {
        board_settled(screen, Arm::Flat) && screen.render().contains('▏')
    });
    let plugin_peek = render_through_plugin(
        &plugin_root(),
        &capture,
        &version,
        &format!("{tree_keys}o\n"),
    );
    if let Err(fault) = peek_drift(&top_peek, &plugin_peek) {
        panic!("{fault}");
    }

    // The negative arm, on the same capture and in the overview arm's shape: a pane header
    // renamed in a **copy** of the plugin has to redden this leg, and the failure has to be
    // readable. `Tree` is the string the terminal paints (`shell.rs:2046`; the comment at
    // `shell.rs:945` still says `Trace` and is stale), so the rename runs that way round.
    let mutated = TempDir::new().expect("a tempdir for the mutated copy");
    let copy = mutated.path().join("web_top");
    copy_tree(&plugin_root(), &copy);
    let layout = copy.join("layout.mjs");
    let before = std::fs::read_to_string(&layout).expect("the copy's layout module");
    const PANE_HEADER: &str = r#"cell("Tree", { fg: "bright", bold: true })"#;
    // An arm that mutated nothing would compare the shipped tree against itself and call the
    // agreement a refusal, so the edit proves it landed — once, in the declaration.
    assert_eq!(
        before.matches(PANE_HEADER).count(),
        1,
        "`layout.mjs` spells its `Tree` pane header once; this arm's rewrite is no longer \
         aimed at the one declaration"
    );
    let renamed = before.replace(
        PANE_HEADER,
        r#"cell("Trace", { fg: "bright", bold: true })"#,
    );
    std::fs::write(&layout, &renamed).expect("write the mutated layout module");
    let drifted = render_through_plugin(&copy, &capture, &version, &tree_keys);
    let fault = run_drift(&top_tree, &drifted, &spans, RunPane::Tree)
        .expect_err("a renamed pane header is drift, and this leg has to say so");
    assert!(
        fault.contains("Tree") && fault.contains("Trace"),
        "the failure names the pane header that moved and what it moved to: {fault}"
    );
    let banner = format!("--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---");
    let (top_half, plugin_half) = fault.split_once(&banner).unwrap_or_else(|| {
        panic!("the failure prints the plugin's screen under its banner: {fault}")
    });
    assert!(
        top_half.contains(&format!("--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---"))
            && top_half.contains("kanshi")
            && plugin_half.contains("kanshi"),
        "the failure prints both screens, so a drift is diagnosable from the output alone: {fault}"
    );
}

// --- the divergence ledger: where web_top differs from afkd top on purpose -----------------

/// One place `@afkd/web_top` differs from `afkd top` **on purpose**: the surface and field
/// it covers, a phrase quoted off the `layout.mjs` line that intends it, and why.
///
/// `intent` is a verbatim phrase rather than a line number because a number goes stale on
/// every unrelated edit above it — and a stale one still "points" somewhere — while a phrase
/// either still occurs exactly once or the entry reddens ([`intent_line`]). Every failure
/// prints the line it resolves to today.
struct Divergence {
    surface: &'static str,
    field: &'static str,
    intent: &'static str,
    why: &'static str,
}

impl Divergence {
    /// The key [`observe`] files a difference under.
    fn key(&self) -> String {
        format!("{} · {}", self.surface, self.field)
    }
}

/// The plugin module every [`Divergence::intent`] is quoted off.
const LEDGER_SOURCE: &str = "layout.mjs";

/// The ledger: every field the plugin's screens read differently from the terminal's over
/// [`ledger_config`], and nothing else. The leg below **derives** the observed set and holds
/// it equal to this one, so a divergence the code grew reddens it as unlisted and one the
/// code closed reddens it as stale — this table is the contract, not a second copy of it.
const LEDGER: &[Divergence] = &[
    Divergence {
        surface: "Info",
        field: "Started",
        intent: "`Started` and `Last run` are **absent**, not forgotten",
        why: "a wall-clock row, and no time-of-day anchor crosses the control wire",
    },
    Divergence {
        surface: "Info",
        field: "Last run",
        intent: "`Started` and `Last run` are **absent**, not forgotten",
        why: "a wall-clock row, and no time-of-day anchor crosses the control wire",
    },
    Divergence {
        surface: "Info",
        field: "Last activity",
        intent: "The `Activity` section spends its rows on what the wire does",
        why: "the `Activity` section spends the rows those two vacate on an elapsed the wire \
              does carry",
    },
    Divergence {
        surface: "Info",
        field: "Next run",
        intent: "`infoview::next_run_phrase` minus its `HH:MM` prefix",
        why: "the countdown without the terminal's `HH:MM` projection, for the same missing \
              anchor",
    },
    Divergence {
        surface: "Info",
        field: "layout",
        intent: "The two **disagree**, and this surface follows the card",
        why: "a borderless two-column grid (`docs/tui-style.md` §1) against `render_info`'s \
              stacked boxes — and it goes two-up on `cols` where the terminal measures its \
              inset body, so at exactly 100 columns the two disagree on the column count too",
    },
];

/// The 1-based line of `intent`'s one occurrence in `source`, or why there is no such line —
/// a phrase that occurs twice names no line at all, which is as broken as one that is gone.
fn intent_line(source: &str, intent: &str) -> Result<usize, String> {
    let at: Vec<usize> = source.match_indices(intent).map(|(at, _)| at).collect();
    match at.as_slice() {
        [at] => Ok(source[..*at].matches('\n').count() + 1),
        _ => Err(format!(
            "`{intent}` occurs {} times in {LEDGER_SOURCE}, not once",
            at.len()
        )),
    }
}

/// Where `entry` points in the shipped tree today, for a failure message.
fn intent_at(entry: &Divergence) -> String {
    let source = std::fs::read_to_string(plugin_root().join(LEDGER_SOURCE))
        .unwrap_or_else(|err| panic!("read the plugin's {LEDGER_SOURCE}: {err}"));
    match intent_line(&source, entry.intent) {
        Ok(line) => format!("{LEDGER_SOURCE}:{line}"),
        Err(why) => why,
    }
}

/// The lane [`ledger_ops`] declares, in the `ops` package — a package service cannot name a
/// lane in `main`, which no package imports (reference §12.2) — so its identity is `ops.heavy`.
/// A bare `queue heavy` resolves to the `normal` priority, which neither surface's `Queues`
/// section prints.
const LANE: &str = "heavy";

/// The service the ledger leg opens the info view on, and the keys that get both surfaces
/// there from the grouped board's first row — `janitor`, `never`, the `ops` header, `kanshi`,
/// `backup`, the grouped order the two share.
///
/// `ops.backup` because it is the lane's member, so the conditional `Queue` row is on the
/// page, and because the terminal's stacked boxes then just fit a 30-row screen (rows 2–27):
/// `janitor`'s and `kanshi`'s `About` band pushes `Total run time` off the bottom. A row the
/// terminal grows there clips a field off the end, which reads here as one-sided on the
/// plugin — red, with both screens printed.
const INFO_SERVICE: &str = "ops.backup";
const INFO_KEYS: &str = "gjjjji";

/// The floors the ledger closes on and the terminal's captures wait for, the drift leg's
/// discipline: the flat arm lists the fixture's four services, and `ops.backup`'s info view
/// carries sixteen fields in five sections on the terminal and fifteen on the page. Floors,
/// so a field added to the fixture is not a reason to touch them.
const FLAT_ROW_FLOOR: usize = 4;
const INFO_FIELD_FLOOR: usize = 14;
const INFO_SECTIONS: usize = 5;

/// [`DRIFT_SERVICES`]' `ops` package with the one thing the drift leg keeps off its board: a
/// lane, so both surfaces draw a `Queues` section and the info view a `Queue` row.
fn ledger_ops() -> String {
    const OPENER: &str = "backup :: service(interval) {\n";
    const IMPORTS: &str = "import \"afkd\"; import \"svc:interval\"\n\n";
    // A fixture edit that renamed the service would otherwise drop the lane in silence, and
    // the `Queues` section would then go uncompared for a reason neither surface is at.
    assert_eq!(
        DRIFT_OPS.matches(OPENER).count(),
        1,
        "`DRIFT_OPS` opens `backup` once; the ledger's lane is no longer aimed at it"
    );
    assert!(
        DRIFT_OPS.starts_with(IMPORTS),
        "`DRIFT_OPS` opens on its imports, which the lane goes after"
    );
    let services = DRIFT_OPS.replace(OPENER, &format!("{OPENER}  queue {LANE}\n"));
    services.replacen(
        IMPORTS,
        &format!("{IMPORTS}{LANE} :: queue {{ capacity 2 }}\n\n"),
        1,
    )
}

impl Screen {
    /// The `Queues` section's column header — the first row whose leading segment is
    /// `Queue` — as [`column_header`](Self::column_header) reads the list's.
    fn queue_header_row(&self) -> Option<usize> {
        (0..self.grid.len()).find(|&at| {
            segments(&self.grid[at])
                .first()
                .is_some_and(|(label, _)| label == "Queue")
        })
    }

    /// The lane rows: everything between the `Queues` header and the first blank row or rule
    /// under it.
    fn queue_rows(&self) -> Vec<&[String]> {
        let Some(header) = self.queue_header_row() else {
            return Vec::new();
        };
        (header + 1..self.grid.len())
            .take_while(|&at| !self.ends_run(at))
            .map(|at| self.grid[at].as_slice())
            .collect()
    }

    /// The `Capacity` cell of the lane row that names `lane`, trimmed, read under the span the
    /// `Queues` header's own label marks out. `None` when there is no such row or column. The
    /// row's first segment is the lane's glyph and its name, one space apart.
    fn lane_capacity(&self, lane: &str) -> Option<String> {
        let header = segments(&self.grid[self.queue_header_row()?]);
        let (_, span) = column_spans(&header, usize::from(DRIFT_COLS))
            .into_iter()
            .find(|(label, _)| label == "Capacity")?;
        self.queue_rows()
            .into_iter()
            .find(|row| {
                segments(row)
                    .first()
                    .is_some_and(|(name, _)| name.split_whitespace().last() == Some(lane))
            })
            .map(|row| cell_text(row, span).trim().to_string())
    }

    /// The footer's segment that opens with `prefix` — a flash, read off the footer rows alone,
    /// so the `Queues` header's own `Queue` label can never stand in for one.
    fn footer_segment(&self, prefix: &str) -> Option<String> {
        (self.footer_start()..self.grid.len())
            .flat_map(|at| segments(&self.grid[at]))
            .map(|(text, _)| text)
            .find(|text| text.starts_with(prefix))
    }
}

/// Every field the two surfaces read differently, keyed `Surface · field`, each with a
/// one-line account of the two readings for the failure message.
type Observed = BTreeMap<String, String>;

/// File `surface · field` in `out` when the two readings differ.
fn note<T: PartialEq + std::fmt::Debug>(
    out: &mut Observed,
    surface: &str,
    field: &str,
    top: T,
    plugin: T,
) {
    if top != plugin {
        out.insert(
            format!("{surface} · {field}"),
            format!("afkd top: {top:?} · web_top: {plugin:?}"),
        );
    }
}

/// The overview-shaped comparison, as a **set** rather than [`drift`]'s first failure: the
/// header line, the load strip's identity, the column header, the row count, each column's
/// cells, and the footer's hints. Run for the grouped board and for the flat arm.
///
/// A row count that differs skips the per-column compare — every column would differ for
/// that one reason, and the ledger names it once.
fn list_divergences(surface: &str, top: &Screen, plugin: &Screen, out: &mut Observed) {
    note(
        out,
        surface,
        "header line",
        header_shape(&top.grid[0]),
        header_shape(&plugin.grid[0]),
    );
    let strip = |screen: &Screen| screen.row_text(1).trim_start().starts_with("CPU");
    note(out, surface, "load strip", strip(top), strip(plugin));
    let (top_header, plugin_header) = (top.column_header(), plugin.column_header());
    note(out, surface, "columns", &top_header, &plugin_header);
    let (top_rows, plugin_rows) = (top.service_rows(), plugin.service_rows());
    note(out, surface, "rows", top_rows.len(), plugin_rows.len());
    if let Some(header) = top_header.filter(|header| Some(header) == plugin_header.as_ref()) {
        if top_rows.len() == plugin_rows.len() {
            for (label, span) in column_spans(&header, usize::from(DRIFT_COLS)) {
                let cells = |rows: &[&[String]]| -> Vec<String> {
                    rows.iter()
                        .map(|row| column_cell(row, &label, span))
                        .collect()
                };
                note(out, surface, &label, cells(&top_rows), cells(&plugin_rows));
            }
        }
    }
    note(
        out,
        surface,
        "footer",
        top.footer_hints(),
        plugin.footer_hints(),
    );
}

/// The `Queues` section: its labels, each label's origin, the lane-row count, and each
/// column's cells — each surface sliced by **its own** header's spans, since a `Queue` column
/// one surface fit wider would otherwise leak its tail into the other's `Usage` span and
/// report a `Usage` difference that is really the `Queue` one.
fn queue_divergences(top: &Screen, plugin: &Screen, out: &mut Observed) {
    let header = |screen: &Screen| {
        screen
            .queue_header_row()
            .map(|at| segments(&screen.grid[at]))
    };
    let (top_header, plugin_header) = (header(top), header(plugin));
    let labels = |header: &Option<Vec<(String, usize)>>| -> Option<Vec<String>> {
        header
            .as_ref()
            .map(|header| header.iter().map(|(label, _)| label.clone()).collect())
    };
    let (top_labels, plugin_labels) = (labels(&top_header), labels(&plugin_header));
    let (top_rows, plugin_rows) = (top.queue_rows(), plugin.queue_rows());
    note(out, "Queues", "rows", top_rows.len(), plugin_rows.len());
    if top_labels != plugin_labels {
        note(out, "Queues", "header", top_labels, plugin_labels);
        return;
    }
    let (Some(top_header), Some(plugin_header)) = (top_header, plugin_header) else {
        return;
    };
    for ((label, mine), (_, theirs)) in top_header.iter().zip(&plugin_header) {
        note(out, "Queues", &format!("{label} origin"), mine, theirs);
    }
    if top_rows.len() != plugin_rows.len() {
        return;
    }
    let cols = usize::from(DRIFT_COLS);
    let (top_spans, plugin_spans) = (
        column_spans(&top_header, cols),
        column_spans(&plugin_header, cols),
    );
    for ((label, mine), (_, theirs)) in top_spans.iter().zip(&plugin_spans) {
        let cells = |rows: &[&[String]], span: (usize, usize)| -> Vec<String> {
            rows.iter().map(|row| cell_text(row, span)).collect()
        };
        note(
            out,
            "Queues",
            label,
            cells(&top_rows, *mine),
            cells(&plugin_rows, *theirs),
        );
    }
}

/// The glyphs `shell::render_info` draws its panels in.
const BOX_GLYPHS: [char; 6] = ['┌', '┐', '└', '┘', '│', '─'];

/// One info screen read as a page: its title, its sections in reading order with the column
/// each sits in, its fields by label, whether it is drawn in boxes, and its footer's hints.
///
/// A model rather than a cell diff because the two info screens share no geometry at all —
/// the terminal stacks bordered boxes, the page lays an open grid — so the only honest
/// comparison is of what each *says*, with the shape reported as one field of its own.
struct InfoPage {
    title: String,
    sections: Vec<(String, usize)>,
    fields: BTreeMap<String, String>,
    boxed: bool,
    footer: Vec<String>,
}

impl InfoPage {
    /// The page's shape as one comparable line — `boxed; col0: Overview, Trigger` — the
    /// section headers in reading order, column by column.
    fn layout(&self) -> String {
        let columns = self
            .sections
            .iter()
            .map(|(_, at)| at + 1)
            .max()
            .unwrap_or(0);
        let mut shape = String::from(if self.boxed { "boxed" } else { "open" });
        for column in 0..columns {
            let names: Vec<&str> = self
                .sections
                .iter()
                .filter(|(_, at)| *at == column)
                .map(|(name, _)| name.as_str())
                .collect();
            shape += &format!("; col{column}: {}", names.join(", "));
        }
        shape
    }
}

/// One segment of an info row, and whether it is a section header.
struct InfoSegment {
    text: String,
    at: usize,
    header: bool,
}

/// The terminal's info screen: a `┌ Title ──┐` row opens a box, its `┌` column plus one is
/// the box's content origin, and the header is the segment two cells right of the `┌`. Every
/// box glyph is blanked before the row is segmented, so a border reads as background and a
/// bottom edge as a blank row.
fn read_boxed_info(screen: &Screen) -> InfoPage {
    let mut origins = BTreeSet::new();
    let mut rows = Vec::new();
    for at in 2..screen.footer_start() {
        let row = &screen.grid[at];
        let corners: Vec<usize> = (0..row.len()).filter(|&col| row[col] == "┌").collect();
        origins.extend(corners.iter().map(|corner| corner + 1));
        let blanked: Vec<String> = row
            .iter()
            .map(|cell| {
                if !cell.is_empty() && cell.chars().all(|c| BOX_GLYPHS.contains(&c)) {
                    " ".to_string()
                } else {
                    cell.clone()
                }
            })
            .collect();
        rows.push(
            segments(&blanked)
                .into_iter()
                .map(|(text, at)| InfoSegment {
                    header: corners.iter().any(|corner| corner + 2 == at),
                    text,
                    at,
                })
                .collect(),
        );
    }
    fold_info(screen, true, rows, origins.into_iter().collect())
}

/// The page's info screen: an open grid with no borders to key off, so a section header is a
/// segment whose text is one of the **terminal's** box titles, and its origin is the origin of
/// the column it heads. A section the page renamed then reads as a field — and surfaces as a
/// `layout` difference and a one-sided field, which is the red it should be.
fn read_open_info(screen: &Screen, titles: &[String]) -> InfoPage {
    let mut origins = BTreeSet::new();
    let mut rows = Vec::new();
    for at in 2..screen.footer_start() {
        let row: Vec<InfoSegment> = segments(&screen.grid[at])
            .into_iter()
            .map(|(text, at)| InfoSegment {
                header: titles.contains(&text),
                text,
                at,
            })
            .collect();
        origins.extend(row.iter().filter(|seg| seg.header).map(|seg| seg.at));
        rows.push(row);
    }
    fold_info(screen, false, rows, origins.into_iter().collect())
}

/// Fold segmented info rows into an [`InfoPage`], the one reading both surfaces share.
///
/// Each segment belongs to the column with the greatest content origin at or left of it. Per
/// column and row, a lone header opens a section; a row whose first segment sits at the
/// column's origin is a field — its label that segment, its value the rest joined by one
/// space, which reads a `Runs … Tokens …` pair row the same on both surfaces; anything else
/// is a **wrap continuation** of that column's last field (the page wraps a long value where
/// the terminal ellipsizes one).
fn fold_info(
    screen: &Screen,
    boxed: bool,
    rows: Vec<Vec<InfoSegment>>,
    origins: Vec<usize>,
) -> InfoPage {
    let mut sections = Vec::new();
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut last: Vec<Option<String>> = vec![None; origins.len().max(1)];
    for row in rows {
        let mut columns: Vec<Vec<InfoSegment>> = (0..last.len()).map(|_| Vec::new()).collect();
        for seg in row {
            let column = origins
                .iter()
                .rposition(|&origin| origin <= seg.at)
                .unwrap_or(0);
            columns[column].push(seg);
        }
        for (column, segs) in columns.into_iter().enumerate() {
            let origin = origins.get(column).copied().unwrap_or(0);
            let Some(first) = segs.first() else {
                continue;
            };
            let rest = || -> String {
                segs[1..]
                    .iter()
                    .map(|seg| seg.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            if first.header && segs.len() == 1 {
                sections.push((first.text.clone(), column));
                last[column] = None;
            } else if first.at == origin {
                fields.insert(first.text.clone(), rest());
                last[column] = Some(first.text.clone());
            } else {
                let more: Vec<&str> = segs.iter().map(|seg| seg.text.as_str()).collect();
                let more = more.join(" ");
                match last[column]
                    .as_ref()
                    .and_then(|label| fields.get_mut(label))
                {
                    Some(value) => {
                        value.push(' ');
                        value.push_str(&more);
                    }
                    None => {
                        fields.insert(more, String::new());
                    }
                }
            }
        }
    }
    InfoPage {
        title: normalise(screen.row_text(0).trim()),
        sections,
        fields,
        boxed,
        footer: screen.footer_hints(),
    }
}

/// [`normalise`] for a prose value: a token's leading `(` and trailing `)`/`,` peeled first,
/// and a run of adjacent durations collapsed to one `<t>` — so `(in 59m 55s)` and `in 1h`
/// read alike wherever the two captures straddle a unit boundary. [`normalise`] itself keeps
/// the drift legs' exact semantics.
fn normalise_phrase(text: &str) -> String {
    let peeled: Vec<&str> = text
        .split_whitespace()
        .map(|token| token.trim_start_matches('(').trim_end_matches([')', ',']))
        .filter(|token| !token.is_empty())
        .collect();
    let mut words: Vec<String> = Vec::new();
    for word in normalise(&peeled.join(" ")).split(' ') {
        if word == "<t>" && words.last().is_some_and(|prev| prev == "<t>") {
            continue;
        }
        words.push(word.to_string());
    }
    words.join(" ")
}

/// The two info screens read as pages — the terminal's boxes first, since its titles are
/// what the page's open grid is read against.
fn info_pages(top: &Screen, plugin: &Screen) -> (InfoPage, InfoPage) {
    let top = read_boxed_info(top);
    let titles: Vec<String> = top.sections.iter().map(|(name, _)| name.clone()).collect();
    let plugin = read_open_info(plugin, &titles);
    (top, plugin)
}

/// The info view: its title, its footer, its shape, and every field by label — present on
/// one side only, or read differently once [`normalise_phrase`]d.
fn info_divergences(top: &InfoPage, plugin: &InfoPage, out: &mut Observed) {
    note(out, "Info", "title", &top.title, &plugin.title);
    note(out, "Info", "footer", &top.footer, &plugin.footer);
    note(out, "Info", "layout", top.layout(), plugin.layout());
    let labels: BTreeSet<&String> = top.fields.keys().chain(plugin.fields.keys()).collect();
    for label in labels {
        let value = |page: &InfoPage| page.fields.get(label).map(|value| normalise_phrase(value));
        note(out, "Info", label, value(top), value(plugin));
    }
}

/// One surface's three screens: the grouped overview (which carries the `Queues` section),
/// the flat arm, and `INFO_SERVICE`'s info view.
struct Captured {
    overview: Screen,
    flat: Screen,
    info: Screen,
}

/// Every field the two surfaces read differently, over all three screens.
fn observe(top: &Captured, plugin: &Captured) -> Observed {
    let mut out = Observed::new();
    list_divergences("Overview", &top.overview, &plugin.overview, &mut out);
    queue_divergences(&top.overview, &plugin.overview, &mut out);
    list_divergences("Flat", &top.flat, &plugin.flat, &mut out);
    let (top_info, plugin_info) = info_pages(&top.info, &plugin.info);
    info_divergences(&top_info, &plugin_info, &mut out);
    out
}

/// Render `frames` through the plugin tree at `plugin` onto the three screens the ledger
/// compares, each through the keys that reach it.
fn capture_plugin(plugin: &Path, frames: &Path, version: &str) -> Captured {
    Captured {
        overview: render_through_plugin(plugin, frames, version, "vg"),
        flat: render_through_plugin(plugin, frames, version, ""),
        info: render_through_plugin(plugin, frames, version, &format!("v{INFO_KEYS}")),
    }
}

/// Why the observed divergence set is not the ledger's: the keys observed and not listed,
/// the keys listed and not observed, and the sentence that says so with every screen pair.
#[derive(Debug)]
struct LedgerFault {
    unlisted: Vec<String>,
    stale: Vec<String>,
    message: String,
}

/// Hold `observed` to [`LEDGER`], then to the floors that keep an empty reading from agreeing
/// with an empty half of it. Every message carries all three screen pairs.
fn check_ledger(observed: &Observed, top: &Captured, plugin: &Captured) -> Result<(), LedgerFault> {
    let screens: String = [
        ("Overview", &top.overview, &plugin.overview),
        ("Flat", &top.flat, &plugin.flat),
        ("Info", &top.info, &plugin.info),
    ]
    .into_iter()
    .map(|(surface, mine, theirs)| {
        format!(
            "\n\n=== {surface} ===\n--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
            mine.render(),
            theirs.render()
        )
    })
    .collect();
    let fault = |message: String| LedgerFault {
        unlisted: Vec::new(),
        stale: Vec::new(),
        message: format!("{message}{screens}"),
    };

    let listed: BTreeSet<String> = LEDGER.iter().map(Divergence::key).collect();
    let unlisted: Vec<String> = observed
        .keys()
        .filter(|key| !listed.contains(*key))
        .cloned()
        .collect();
    let stale: Vec<String> = LEDGER
        .iter()
        .map(Divergence::key)
        .filter(|key| !observed.contains_key(key))
        .collect();
    if !unlisted.is_empty() || !stale.is_empty() {
        let mut message = String::from("web_top's divergences from afkd top are not the ledger's");
        for key in &unlisted {
            message += &format!(
                "\n  unlisted `{key}` — {}; ledger it with the line that intends it, or close it",
                observed[key]
            );
        }
        for entry in LEDGER.iter().filter(|entry| stale.contains(&entry.key())) {
            message += &format!(
                "\n  stale `{}` ({}: {}) — the two surfaces now agree here; drop the entry",
                entry.key(),
                intent_at(entry),
                entry.why
            );
        }
        return Err(LedgerFault {
            unlisted,
            stale,
            message: format!("{message}{screens}"),
        });
    }

    // …and the floors, last, as [`drift`] closes: a reader that saw nothing on both sides
    // agrees with itself, and would pass every entry that is not about that screen.
    for (whose, screens) in [("afkd top", top), ("web_top", plugin)] {
        let rows = screens.overview.service_rows().len();
        if rows < SERVICE_ROW_FLOOR {
            return Err(fault(format!(
                "{whose}'s overview listed {rows} service rows; the fixture ships {SERVICE_ROW_FLOOR}"
            )));
        }
        if screens.overview.queue_rows().is_empty() {
            return Err(fault(format!(
                "{whose}'s overview drew no lane row, so the `Queues` section was never compared"
            )));
        }
        let rows = screens.flat.service_rows().len();
        if rows < FLAT_ROW_FLOOR {
            return Err(fault(format!(
                "{whose}'s flat arm listed {rows} rows; the fixture ships {FLAT_ROW_FLOOR} services"
            )));
        }
    }
    let (top_info, plugin_info) = info_pages(&top.info, &plugin.info);
    for (whose, page) in [("afkd top", &top_info), ("web_top", &plugin_info)] {
        if page.fields.len() < INFO_FIELD_FLOOR || page.sections.len() != INFO_SECTIONS {
            return Err(fault(format!(
                "{whose}'s info view read as {} fields in {} sections ({:?}); `{INFO_SERVICE}` carries at least {INFO_FIELD_FLOOR} in {INFO_SECTIONS}",
                page.fields.len(),
                page.sections.len(),
                page.layout()
            )));
        }
    }
    Ok(())
}

#[test]
fn web_tops_divergences_from_afkd_top_are_exactly_the_ledgers() {
    // The overview leg covers the list, and is silent — by scope — about the `Queues` section,
    // the info view and the flat arm, so a divergence in any of those would redden nothing.
    // This leg reads all three screens off both surfaces for one fixture, collects every
    // field that differs, and holds that set **equal** to [`LEDGER`]: a new divergence is
    // unlisted, a closed one is stale, and both are red.
    if !python3_available() {
        eprintln!("skipping the ledger leg: python3 is not on PATH, and the relay that carries the frames is python");
        return;
    }
    if !node_available() {
        eprintln!(
            "skipping the ledger leg: node is not on PATH, and the plugin's renderer is javascript"
        );
        return;
    }
    let ops = ledger_ops();
    let (_daemon, dir, port) = daemon_serving(
        &Tree {
            main: DRIFT_MAIN,
            packages: &[("ops", &ops)],
        },
        "listen \"127.0.0.1:0\"\n",
    );
    let scratch = TempDir::new().expect("a tempdir for the capture");

    // The overview leg's order, for its reasons: the snapshot lands before the stop, so the
    // fold reaches the same stopped board the terminal's later attach starts from.
    let mut sse = Sse::admitted(port);
    let (id, welcome) = sse.handshake_with_welcome();
    let version = welcome["daemon"]
        .as_str()
        .unwrap_or_else(|| panic!("the welcome names the daemon's version: {welcome}"))
        .to_string();
    let mut frames: Vec<String> = Vec::new();
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {frames:?}"
    );
    let (status, body) = post_command(
        port,
        &serde_json::json!({"stream": id, "command": "stop", "service": STOPPED}),
    );
    assert_eq!(status, 200, "POST /command stop: {body}");
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["event"] == "service_paused"
            && f["service"] == STOPPED
            && f["paused"] == true),
        "the stop never settled on the stream; it carried {frames:?}"
    );

    // `afkd top` boots **flat** on a fresh home, which is the one screen of the three only it
    // can paint — so it is caught first, before any `v`. A daemon that ever booted grouped
    // fails this wait with the grouped screen printed rather than comparing the wrong arm.
    let tui = spawn_captured_sized(dir.path(), &["top"], &TOP_TERM_ENV, DRIFT_COLS, DRIFT_ROWS);
    let flat = settled(&tui, "the flat arm", |screen| {
        screen.column_header().is_some()
            && screen.service_rows().len() >= FLAT_ROW_FLOOR
            && !screen.render().contains('├')
            && screen.footer_hints().len() >= FOOTER_HINT_FLOOR
            && !screen.row_text(1).trim().is_empty()
    });
    tui.send(b"v");
    if !tui.wait_until(Duration::from_secs(5), |s| s.contains('├')) {
        tui.send(b"v");
        assert!(
            tui.wait_until(BUDGET, |s| s.contains('├')),
            "two `v` presses and the terminal is still not on the grouped tree:\n{}",
            tui.screen()
        );
    }
    tui.send(b"g");
    let overview = settled(&tui, "a board with a `Queues` section", |screen| {
        board_settled(screen, Arm::Grouped) && !screen.queue_rows().is_empty()
    });
    for key in INFO_KEYS.trim_start_matches('g').bytes() {
        tui.send(&[key]);
    }
    let info = settled(&tui, &format!("`{INFO_SERVICE}`'s info view"), |screen| {
        let page = read_boxed_info(screen);
        screen.row_text(0).contains(INFO_SERVICE)
            && page.fields.len() >= INFO_FIELD_FLOOR
            && page.sections.len() == INFO_SECTIONS
            && !page.footer.is_empty()
    });
    let terminal = Captured {
        overview,
        flat,
        info,
    };
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "host_load"),
        "no host reading crossed the stream; the capture carried {} frames",
        frames.len()
    );
    let capture = scratch.path().join("frames.jsonl");
    std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");

    let page = capture_plugin(&plugin_root(), &capture, &version);
    if let Err(fault) = check_ledger(&observe(&terminal, &page), &terminal, &page) {
        panic!("{}", fault.message);
    }

    // The two negative arms, on the same capture and terminal screens, each on a **copy** of
    // the plugin — one per direction the ledger can be wrong in. Each rewrite proves it
    // landed once, in the declaration, or the arm would compare the shipped tree against
    // itself and call the agreement a refusal.
    let mutate = |from: &str, to: &str| -> Captured {
        let mutated = TempDir::new().expect("a tempdir for the mutated copy");
        let copy = mutated.path().join("web_top");
        copy_tree(&plugin_root(), &copy);
        let layout = copy.join(LEDGER_SOURCE);
        let before = std::fs::read_to_string(&layout).expect("the copy's layout module");
        assert_eq!(
            before.matches(from).count(),
            1,
            "`{LEDGER_SOURCE}` spells `{from}` once; this arm's rewrite is no longer aimed at \
             the one declaration"
        );
        std::fs::write(&layout, before.replace(from, to)).expect("write the mutated module");
        capture_plugin(&copy, &capture, &version)
    };

    // A fourth divergence: an info label renamed on the page only. `Faults` is shorter than
    // `Diagnostics (swallowed)`, so the page-wide label column does not move and the rename
    // is the only thing that did — read as one field the page lost and one it grew.
    let renamed = mutate(r#"field("Failures", "#, r#"field("Faults", "#);
    let fault = check_ledger(&observe(&terminal, &renamed), &terminal, &renamed)
        .expect_err("a divergence the ledger does not name has to redden it");
    assert_eq!(
        (fault.unlisted.as_slice(), fault.stale.as_slice()),
        (
            ["Info · Failures".to_string(), "Info · Faults".to_string()].as_slice(),
            [].as_slice()
        ),
        "the fault names exactly the field that moved and what it moved to: {}",
        fault.message
    );
    let banner = format!("--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---");
    let (top_half, plugin_half) = fault.message.split_once(&banner).unwrap_or_else(|| {
        panic!(
            "the failure prints the plugin's screens under its banner: {}",
            fault.message
        )
    });
    assert!(
        top_half.contains(&format!("--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---"))
            && top_half.contains("kanshi")
            && plugin_half.contains("kanshi")
            && plugin_half.contains("Faults"),
        "the failure prints both surfaces' screens, so it is diagnosable from the output alone: {}",
        fault.message
    );

    // A closed divergence: the page's `Last activity` row dropped, which the terminal's
    // `Activity` box never had, so its entry describes a difference the code no longer has.
    let closed = mutate(
        r#"field("Last activity", activity.text === "" ? "none" : activity.text),"#,
        "",
    );
    let fault = check_ledger(&observe(&terminal, &closed), &terminal, &closed)
        .expect_err("a divergence the code closed has to redden the ledger that still names it");
    assert_eq!(
        (fault.unlisted.as_slice(), fault.stale.as_slice()),
        (
            [].as_slice(),
            ["Info · Last activity".to_string()].as_slice()
        ),
        "the fault names exactly the entry the code closed: {}",
        fault.message
    );
    assert!(
        fault.message.contains(&format!("{LEDGER_SOURCE}:")),
        "a stale entry is printed with the line that intended it: {}",
        fault.message
    );
}

/// The canonical name of the ledger fixture's lane: `heavy`, declared in the `ops` package.
const LANE_NAME: &str = "ops.heavy";

#[test]
fn a_lane_row_l_moves_the_lane_on_afkd_top_and_web_top_alike() {
    // The lane verb end to end, against a real daemon, from both ends. The page's `l` on the
    // lane row is pressed through its own session seam and the body it would post is posted;
    // then `afkd top`'s own `l`. After each, the daemon's log holds the control, and both
    // surfaces show the lane's new capacity and flash afkd top's sentence for it — read off
    // each screen and held equal to each other, not only to a literal.
    if !python3_available() {
        eprintln!("skipping the lane leg: python3 is not on PATH, and the relay is python");
        return;
    }
    if !node_available() {
        eprintln!(
            "skipping the lane leg: node is not on PATH, and the plugin's dispatch is javascript"
        );
        return;
    }
    let ops = ledger_ops();
    let (_daemon, dir, port) = daemon_serving(
        &Tree {
            main: DRIFT_MAIN,
            packages: &[("ops", &ops)],
        },
        "listen \"127.0.0.1:0\"\n",
    );
    let scratch = TempDir::new().expect("a tempdir for the capture");
    let capture = scratch.path().join("frames.jsonl");

    let mut sse = Sse::admitted(port);
    let (id, welcome) = sse.handshake_with_welcome();
    let version = welcome["daemon"]
        .as_str()
        .unwrap_or_else(|| panic!("the welcome names the daemon's version: {welcome}"))
        .to_string();
    let mut frames: Vec<String> = Vec::new();
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {frames:?}"
    );

    // `afkd top` boots flat, so `G` lands both surfaces on the last selectable row: the lane.
    let tui = spawn_captured_sized(dir.path(), &["top"], &TOP_TERM_ENV, DRIFT_COLS, DRIFT_ROWS);
    let before = settled(&tui, "a board with the lane at its declared 2", |screen| {
        screen.lane_capacity(LANE_NAME).as_deref() == Some("2")
            && screen.footer_hints().len() >= FOOTER_HINT_FLOOR
    });

    // The page presses `G` then `l`, and posts the one body that comes back.
    std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");
    let (page, commands) = press_through_plugin(&plugin_root(), &capture, &version, "Gl");
    assert_eq!(
        page.lane_capacity(LANE_NAME).as_deref(),
        Some("2"),
        "the page shows the declared 2 before the daemon answers:\n{}",
        page.render()
    );
    assert_eq!(
        commands,
        [serde_json::json!({"command": "queue_parallelism", "queue": LANE_NAME, "parallelism": 3})],
        "the page's `l` on the lane row asks for the capacity on screen plus one:\n{}\n{}",
        before.render(),
        page.render()
    );
    let mut body = commands[0].clone();
    body["stream"] = serde_json::json!(id);
    let (status, reply) = post_command(port, &body);
    assert_eq!(status, 200, "POST /command queue_parallelism: {reply}");

    // `n` is each round's capacity; `who` pressed the key.
    let mut read_back = |n: u32, who: &str, frames: &mut Vec<String>| {
        let log = wait_for_daemon_log(
            dir.path(),
            &format!("queue {LANE_NAME} capacity {n}"),
            BUDGET,
        );
        assert!(
            log.contains(&format!("queue {LANE_NAME} capacity {n}")),
            "the daemon never logged {who}'s control:\n{log}"
        );
        assert!(
            sse.collect_frames(BUDGET, frames, |f| f["meta"] == "queue_parallelism"
                && f["parallelism"] == n),
            "the daemon's answer to {who} never crossed the stream; it carried {frames:?}"
        );
        let flash = format!("Queue {LANE_NAME} · capacity set to {n}");
        let terminal = settled(&tui, &format!("the lane at {n}, flashed"), |screen| {
            screen.lane_capacity(LANE_NAME) == Some(n.to_string())
                && screen.footer_segment("Queue ").as_deref() == Some(flash.as_str())
        });
        std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");
        let page = render_through_plugin(&plugin_root(), &capture, &version, "G");
        let screens = format!(
            "--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
            terminal.render(),
            page.render()
        );
        assert_eq!(
            page.lane_capacity(LANE_NAME),
            terminal.lane_capacity(LANE_NAME),
            "after {who}'s `l` both surfaces read one capacity:\n{screens}"
        );
        assert_eq!(
            page.footer_segment("Queue "),
            terminal.footer_segment("Queue "),
            "…and flash one sentence:\n{screens}"
        );
    };
    read_back(3, "the page", &mut frames);

    // `afkd top`'s own `l`: the page learns of it only from the daemon's broadcast.
    tui.send(b"G");
    tui.send(b"l");
    read_back(4, "afkd top", &mut frames);
}

/// A lane the ledger fixture does not declare, so the daemon refuses any command naming it.
const GHOST_LANE: &str = "ops.ghost";

/// `notice::REFUSED`, the class glyph afkd top opens every refusal line with.
const REFUSED: &str = "✕ ";

#[test]
fn a_refused_command_flashes_the_daemons_error_alike_on_afkd_top_and_web_top() {
    // A daemon refusal end to end, against a real daemon, from both ends. The daemon answers a
    // lane it does not have with `meta.error`, to the asker alone, and no key of afkd top's
    // names such a lane: so afkd top attaches through a [`Tap`], which writes the command onto
    // its own upstream, and the page posts the same command through the relay. Each surface's
    // flash is read off its screen and held equal to the other's, behind afkd top's glyph.
    if !python3_available() {
        eprintln!("skipping the refusal leg: python3 is not on PATH, and the relay is python");
        return;
    }
    if !node_available() {
        eprintln!(
            "skipping the refusal leg: node is not on PATH, and the plugin's dispatch is javascript"
        );
        return;
    }
    let ops = ledger_ops();
    let (_daemon, dir, port) = daemon_serving(
        &Tree {
            main: DRIFT_MAIN,
            packages: &[("ops", &ops)],
        },
        "listen \"127.0.0.1:0\"\n",
    );
    let scratch = TempDir::new().expect("a tempdir for the capture");
    let capture = scratch.path().join("frames.jsonl");

    let mut sse = Sse::admitted(port);
    let (id, welcome) = sse.handshake_with_welcome();
    let version = welcome["daemon"]
        .as_str()
        .unwrap_or_else(|| panic!("the welcome names the daemon's version: {welcome}"))
        .to_string();
    let mut frames: Vec<String> = Vec::new();
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "snapshot"),
        "the attach snapshot never arrived; the stream carried {frames:?}"
    );

    // afkd top asks: the command is written onto its own attach, so the answer is its own.
    let tap = Tap::forwarding_to(state_dir(dir.path()).join("sock"));
    let state_home = tap.state_home().to_str().expect("a UTF-8 tap path");
    let tui = spawn_captured_sized(
        dir.path(),
        &["top"],
        &TOP_TERM_ENV
            .iter()
            .copied()
            .chain([("XDG_STATE_HOME", state_home)])
            .collect::<Vec<_>>(),
        DRIFT_COLS,
        DRIFT_ROWS,
    );
    settled(&tui, "a board attached through the tap", |screen| {
        screen.lane_capacity(LANE_NAME).as_deref() == Some("2")
            && screen.footer_hints().len() >= FOOTER_HINT_FLOOR
    });
    let command =
        serde_json::json!({"command": "queue_parallelism", "queue": GHOST_LANE, "parallelism": 3});
    let mut line = command.clone();
    line["type"] = serde_json::json!("command");
    tap.inject(&line);
    let terminal = settled(&tui, "afkd top's flash of the refusal", |screen| {
        screen.footer_segment(REFUSED).is_some()
    });

    // The page asks the same thing through the relay, and renders what came back.
    let mut body = command;
    body["stream"] = serde_json::json!(id);
    let (status, reply) = post_command(port, &body);
    assert_eq!(status, 200, "POST /command queue_parallelism: {reply}");
    assert!(
        sse.collect_frames(BUDGET, &mut frames, |f| f["meta"] == "error"),
        "the daemon's refusal never crossed the stream; it carried {frames:?}"
    );
    let error: serde_json::Value =
        serde_json::from_str(frames.last().expect("the refusal")).expect("a frame is JSON");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(GHOST_LANE),
        "the daemon's refusal names the lane: {error}"
    );
    std::fs::write(&capture, frames.join("\n") + "\n").expect("write the captured frames");
    let page = render_through_plugin(&plugin_root(), &capture, &version, "");

    let screens = format!(
        "--- afkd top, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}\n--- {NAME}, {DRIFT_COLS}x{DRIFT_ROWS} ---\n{}",
        terminal.render(),
        page.render()
    );
    let flashed = page.footer_segment(REFUSED);
    assert_eq!(
        flashed,
        terminal.footer_segment(REFUSED),
        "both surfaces flash one refusal:\n{screens}"
    );
    assert_eq!(
        flashed,
        Some(format!("{REFUSED}{message}")),
        "…and it is the daemon's sentence behind afkd top's glyph:\n{screens}"
    );
}

#[test]
fn every_ledger_entry_names_a_line_that_intends_it() {
    // The ledger's third column, checked where it can be without node or python: each
    // `intent` still occurs exactly once in the module it quotes, so an entry cannot outlive
    // the comment that justified it, and no two entries claim one field.
    let source = std::fs::read_to_string(plugin_root().join(LEDGER_SOURCE))
        .expect("the plugin's layout module");
    let mut keys = BTreeSet::new();
    for entry in LEDGER {
        if let Err(why) = intent_line(&source, entry.intent) {
            panic!("the ledger's `{}` entry names no line: {why}", entry.key());
        }
        assert!(
            keys.insert(entry.key()),
            "the ledger names `{}` twice",
            entry.key()
        );
    }
    // The info view has entries, so a ledger trimmed to agree with a broken reader cannot drop
    // the surface. The `Queues` section and the flat arm have none: they are compared as
    // strictly as the grouped tree, any divergence there is unlisted, and [`check_ledger`]'s
    // floors keep an empty reading of either from agreeing with itself.
    assert!(
        LEDGER.iter().any(|entry| entry.surface == "Info"),
        "the ledger covers the `Info` surface"
    );
}

/// The field names of a `view` object literal, read out of `source` between `opener` and
/// `closer` — the two spellings the page and the driver each use for the same shape.
fn view_fields(source: &str, opener: &str, closer: &str) -> Vec<String> {
    let body = source
        .split_once(opener)
        .unwrap_or_else(|| panic!("this source has no `{opener}`"))
        .1
        .split_once(closer)
        .unwrap_or_else(|| panic!("the view literal after `{opener}` never closes"))
        .0;
    let mut fields: Vec<String> = body
        .lines()
        .filter_map(|line| {
            let name = line.trim().split([':', ',']).next()?.to_string();
            (!name.is_empty() && name.chars().all(char::is_alphanumeric)).then_some(name)
        })
        .collect();
    fields.sort();
    fields
}

#[test]
fn the_drift_drivers_view_matches_the_pages_own() {
    // The drift leg only means anything while its driver reads `layout()` through the **same**
    // view the page does. Nothing enforces that at run time: an option `top.mjs` grows and
    // `web_top_screen.mjs` does not would simply render a different screen, and the leg would
    // report it as the terminal disagreeing with the plugin — blaming the two surfaces for a
    // gap in the harness between them. So the two field lists are held against each other
    // here, textually, which is also why this leg needs neither node nor python and runs
    // wherever `cargo test` does.
    let page = std::fs::read_to_string(plugin_root().join("top.mjs")).expect("the page's shell");
    let driver = std::fs::read_to_string(screen_driver()).expect("the drift leg's driver");
    let theirs = view_fields(
        &page,
        "function view(cols, rows, now) {\n  return {\n",
        "\n  };",
    );
    let ours = view_fields(&driver, "const view = () => ({\n", "\n});");
    assert_eq!(
        ours, theirs,
        "`web_top_screen.mjs`'s view bag has drifted from `top.mjs`'s; copy the page's field \
         for field, or the drift leg is comparing two different screens"
    );
    // A floor, so a parse that matched nothing cannot agree with another parse that matched
    // nothing: the bag carries the viewport, the clock, the version and the whole session.
    assert!(
        theirs.len() >= 13,
        "the page's view bag reads as only {theirs:?}; the opener this scan keys off has moved"
    );
}
