//! Speaking the plugin wire to the real `afkd-jira` exec, as afkd does: one child, one JSON
//! request line at a time on its stdin, one reply line read back off its stdout, every read
//! bounded so a wedged child fails the test rather than hanging it.

#![allow(dead_code)]

pub mod fake;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use self::fake::{FakeJira, EMAIL, TOKEN};

/// How long one call may take: a claim costs three seconds of settle, and a lost race with
/// the claim after it six.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// afkd's cap on a reply line, newline included.
const MAX_LINE: usize = 64 * 1024;

/// This afkd process's claim owner, as `hello` carries it.
pub const OWNER: &str = "afkd-4242";

/// The settings of a service claiming from `OPS`'s `To Do`, on the site at `url`.
pub fn settings(url: &str) -> Value {
    json!({ "url": url, "email": EMAIL, "token": TOKEN,
            "project": ["OPS"], "claim_from": ["To Do"] })
}

/// The `hello` afkd sends a service of the `issue` kind with `settings`.
fn greeting(settings: Value) -> Value {
    json!({ "call": "hello", "proto": 2, "kind": "issue",
            "service": "afkd::develop", "roster": ["afkd::develop"],
            "owner": OWNER, "settings": settings })
}

/// An empty directory of one test's own, deleted when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    /// A directory named for the test `name` and this test run.
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("afkd-jira-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("make a temp dir");
        Self(dir)
    }

    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One running plugin.
pub struct Plugin {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    /// The thread copying stderr in, which ends once the child has closed it.
    stderr_reader: Option<thread::JoinHandle<()>>,
}

impl Plugin {
    /// Spawn the exec cargo built for this test run.
    pub fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_afkd-jira"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn afkd-jira");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || loop {
            let mut line = String::new();
            match stdout.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if tx.send(line).is_err() => break,
                Ok(_) => {}
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let mut err = child.stderr.take().expect("piped stderr");
        let stderr_reader = thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(read @ 1..) = err.read(&mut chunk) {
                sink.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&chunk[..read]));
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines,
            stderr,
            stderr_reader: Some(stderr_reader),
        }
    }

    /// Spawn and greet with `settings`, asserting it arms.
    pub fn armed(settings: Value) -> Self {
        let mut plugin = Self::spawn();
        let reply = plugin.hello(settings);
        assert_eq!(reply["ok"], true, "hello refused: {}", plugin.stderr());
        plugin
    }

    /// Spawn and greet with `settings`, naming `state_dir` as the plugin's own directory,
    /// asserting it arms.
    pub fn armed_in(settings: Value, state_dir: &Path) -> Self {
        let mut plugin = Self::spawn();
        let mut greeting = greeting(settings);
        greeting["state_dir"] = json!(state_dir);
        let reply = plugin.call(greeting);
        assert_eq!(reply["ok"], true, "hello refused: {}", plugin.stderr());
        plugin
    }

    /// Greet as afkd does: the kind, its settings and the claim owner.
    pub fn hello(&mut self, settings: Value) -> Value {
        self.call(greeting(settings))
    }

    /// Write one request and read its reply line: under afkd's cap, newline-terminated, one
    /// JSON object.
    pub fn call(&mut self, request: Value) -> Value {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{request}").expect("write a request");
        let line = self.lines.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| {
            panic!(
                "no reply to {request} within {CALL_TIMEOUT:?}; stderr: {}",
                self.stderr()
            )
        });
        assert!(line.len() <= MAX_LINE, "a reply of {} bytes", line.len());
        assert!(line.ends_with('\n'), "an unterminated reply: {line:?}");
        let reply: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("a reply that is not JSON ({e}): {line:?}"));
        assert!(reply.is_object(), "{line}");
        reply
    }

    /// Call the action `action` with `args`, as a slot of this service does.
    pub fn action(&mut self, action: &str, args: Value) -> Value {
        self.call(json!({ "call": "call", "action": action, "args": args }))
    }

    /// Poll, and return the unit it hands over.
    pub fn claim(&mut self) -> Value {
        let reply = self.call(json!({ "call": "poll" }));
        assert_eq!(reply["fire"], true, "{reply}; stderr: {}", self.stderr());
        reply["unit"].clone()
    }

    /// Everything the child has written to stderr so far.
    pub fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Close stdin as afkd does when a service disarms, hold the child to a clean exit with
    /// no line nobody asked for, and return its stderr.
    pub fn finish(mut self) -> String {
        self.stdin.take();
        let deadline = Instant::now() + CALL_TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait on the child") {
                break status;
            }
            assert!(Instant::now() < deadline, "the child did not exit");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(
            status.success(),
            "exit {status:?}; stderr: {}",
            self.stderr()
        );
        let extra: Vec<String> = self.lines.try_iter().collect();
        assert!(extra.is_empty(), "lines no request asked for: {extra:?}");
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

/// Call the action `action` with `args` as afkd does from outside the plugin's services: a
/// child started for the one call, sent no `hello`. Returns the reply and the child's stderr.
pub fn once(action: &str, args: Value) -> (Value, String) {
    let mut plugin = Plugin::spawn();
    let reply = plugin.call(json!({ "call": "call", "proto": 2, "action": action,
                                    "args": args, "settings": {} }));
    (reply, plugin.finish())
}

/// The handle a slot is passed for the claimed `unit`: its fields, id and key.
pub fn handle(unit: &Value) -> Value {
    let mut handle = unit["fields"].clone();
    handle["id"] = unit["id"].clone();
    handle["key"] = unit["key"].clone();
    handle
}

/// The text of every comment on the issue `key`, oldest first.
pub fn comments(jira: &FakeJira, key: &str) -> Vec<String> {
    jira.issue(key).comments.iter().map(|c| c.text()).collect()
}
