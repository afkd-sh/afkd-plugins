//! Speaking the plugin wire to the real `afkd-telegram` exec, as afkd does: one child, one
//! JSON request line at a time on its stdin, one reply line read back off its stdout,
//! every read bounded so a wedged child fails the test rather than hanging it.

#![allow(dead_code)]

pub mod fake;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// How long one call may take. afkd's own deadline is 60 s; a call here is a handful of
/// loopback round trips, and at most a one-second 429 wait.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// afkd's line cap, newline included.
pub const MAX_LINE: usize = 64 * 1024;

/// One running plugin.
pub struct Plugin {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    /// The thread copying stderr in, which ends once the child has closed it.
    stderr_reader: Option<thread::JoinHandle<()>>,
    /// Requests written, and replies read — equal whenever no call is outstanding.
    asked: usize,
    answered: usize,
}

impl Plugin {
    /// Spawn the exec cargo built for this test run.
    pub fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_afkd-telegram"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn afkd-telegram");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let err = child.stderr.take().expect("piped stderr");
        let stderr_reader = thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut sink = sink.lock().unwrap();
                sink.push_str(&line);
                sink.push('\n');
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines,
            stderr,
            stderr_reader: Some(stderr_reader),
            asked: 0,
            answered: 0,
        }
    }

    /// Spawn and greet with `settings`, asserting it arms.
    pub fn armed(settings: Value) -> Self {
        let mut plugin = Self::spawn();
        let reply = plugin.hello(settings);
        assert_eq!(reply["ok"], true, "hello refused: {}", plugin.stderr());
        plugin
    }

    /// Spawn and greet with `settings` and the plugin's own directory `state_dir`, asserting
    /// it arms.
    pub fn armed_in(settings: Value, state_dir: &Path) -> Self {
        let mut plugin = Self::spawn();
        let reply = plugin.hello_in(settings, state_dir);
        assert_eq!(reply["ok"], true, "hello refused: {}", plugin.stderr());
        plugin
    }

    /// Greet as today's afkd does: the kind and its settings, and who is asking beside them.
    pub fn hello(&mut self, settings: Value) -> Value {
        self.call(json!({"call": "hello", "proto": 2, "kind": "message",
                         "service": "ops", "roster": ["ops"], "owner": "afkd-4242",
                         "settings": settings}))
    }

    /// Greet with the plugin's own directory `state_dir` beside the rest, as afkd does.
    pub fn hello_in(&mut self, settings: Value, state_dir: &Path) -> Value {
        self.call(json!({"call": "hello", "proto": 2, "kind": "message",
                         "service": "ops", "roster": ["ops"], "owner": "afkd-4242",
                         "settings": settings, "state_dir": state_dir}))
    }

    /// Tell the plugin a unit's run ended, as afkd does, its facts left out.
    pub fn finish_unit(&mut self, key: &str) -> Value {
        self.call(
            json!({"call": "finish", "id": "x", "key": key, "outcome": "clean",
                         "facts": {}}),
        )
    }

    /// Give a unit back, as afkd does.
    pub fn release(&mut self, key: &str) -> Value {
        self.call(json!({"call": "release", "key": key, "handed_back": true}))
    }

    /// One action on this child, as afkd sends it on an armed service's: its name and its
    /// arguments.
    pub fn act(&mut self, action: &str, args: Value) -> Value {
        self.call(json!({"call": "call", "action": action, "args": args}))
    }

    /// Write one request and read its reply line: under afkd's cap, newline-terminated,
    /// one JSON object.
    pub fn call(&mut self, request: Value) -> Value {
        let line = self.call_raw(request);
        assert!(
            line.len() <= MAX_LINE,
            "a reply line over afkd's cap: {}",
            line.len()
        );
        assert!(line.ends_with('\n'), "an unterminated reply: {line:?}");
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|e| {
            panic!("stdout carried a line that is not a JSON reply ({e}): {line:?}")
        });
        assert!(reply.is_object(), "{line}");
        reply
    }

    /// Write one request and read the raw reply line.
    pub fn call_raw(&mut self, request: Value) -> String {
        self.send(&request);
        let line = self.lines.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| {
            panic!(
                "no reply to {request} within {CALL_TIMEOUT:?}; stderr: {}",
                self.stderr()
            )
        });
        self.answered += 1;
        line
    }

    /// Write one request without waiting for anything.
    pub fn send(&mut self, request: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{request}").expect("write a request");
        stdin.flush().expect("flush a request");
        self.asked += 1;
    }

    pub fn poll(&mut self) -> Value {
        self.call(json!({"call": "poll"}))
    }

    /// Everything the child has written to stderr so far.
    pub fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Wait until stderr contains `needle`, for a line written just before an exit.
    pub fn stderr_soon(&self, needle: &str) -> String {
        let deadline = Instant::now() + CALL_TIMEOUT;
        loop {
            let text = self.stderr();
            if text.contains(needle) || Instant::now() > deadline {
                return text;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until stderr holds at least `n` lines, for lines that share their text — a
    /// needle is found at its first copy.
    pub fn stderr_lines_soon(&self, n: usize) -> String {
        let deadline = Instant::now() + CALL_TIMEOUT;
        loop {
            let text = self.stderr();
            if text.lines().count() >= n || Instant::now() > deadline {
                return text;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for the child to exit on its own.
    pub fn exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + CALL_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait on the child") {
                return status;
            }
            assert!(Instant::now() < deadline, "the child did not exit");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Close stdin as afkd does when a service disarms, and hold the child to the
    /// wire's discipline: it exits cleanly, and stdout carried exactly one line per
    /// request and nothing else. Everything it wrote to stderr comes back.
    pub fn finish(mut self) -> String {
        self.stdin.take();
        let status = self.exit();
        assert!(
            status.success(),
            "exit {status:?}; stderr: {}",
            self.stderr()
        );
        assert_eq!(self.asked, self.answered, "a request went unanswered");
        let extra: Vec<String> = self.lines.try_iter().collect();
        assert!(
            extra.is_empty(),
            "stdout carried lines no request asked for: {extra:?}"
        );
        if let Some(reader) = self.stderr_reader.take() {
            reader.join().expect("the stderr reader");
        }
        self.stderr()
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A scratch directory standing in for an attempt's, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("afkd-telegram-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create a temp dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
