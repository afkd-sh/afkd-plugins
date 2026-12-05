//! The harness the drift gate drives afkd through. Every command (`install`, `run`, …) runs
//! the `afk` first on `PATH` ([`afk_path`]) and the daemon runs the `afkd` first on `PATH`
//! ([`afkd_path`]), each with `$HOME` pinned to a temp dir and `$TMPDIR` pinned under it
//! ([`temp_root`]), so nothing here builds afkd or reaches the operator's own daemon, its runs
//! in flight or another crate's. It is the headless half of `@afkd/web_top`'s harness,
//! copied rather than shared: this gate paints no screen, so it carries none of the PTY.
//!
//! The board the plugin reads is [`fake`], the loopback fake the plugin's own reads suite runs
//! against — included from the plugin's tree, never copied, so the two suites cannot come to
//! disagree about what the board's API answers. It records every request it should never have
//! been sent, so a leg here is a conformance check of what a real daemon made the plugin send.
//!
//! The plugin index and the release asset an install by name fetches are each a [`Loopback`],
//! a server that records the requests it answers.
//!
//! ## No hangs on failure
//!
//! Every wait is bounded, and every real spawn is held in a [`Daemon`] that kills and reaps it
//! on drop, so a failing leg fails loudly rather than hanging the test binary or leaking an
//! afkd that outlives the run.

#[allow(
    dead_code,
    reason = "the fake serves the plugin's own reads suite too, which seeds more than these legs"
)]
#[path = "../../../../../@afkd_cloud/board/tests/common/fake.rs"]
pub mod fake;

use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The first executable `name` on `PATH`, the install the operator's own afkd runs. It is
/// never built here — a plugin is checked against the afkd it will meet — so a host without
/// one fails every leg that needs it, and says which binary is missing.
fn on_path(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| {
            panic!("no `{name}` on PATH: this gate runs the installed afkd and never builds one")
        })
}

/// The `afk` this gate runs every command through: the first one on `PATH`.
pub(crate) fn afk_path() -> PathBuf {
    on_path("afk")
}

/// The `afkd` this gate runs the daemon from: the first one on `PATH`. It takes no command.
pub(crate) fn afkd_path() -> PathBuf {
    on_path("afkd")
}

/// The afkd-sh/afkd.sh checkout `AFKD_SITE_SRC` names, for the leg that reads the plugin index
/// the site serves. Without one that leg skips loudly.
pub(crate) fn site_src() -> Option<PathBuf> {
    std::env::var_os("AFKD_SITE_SRC")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// afkd's config directory under a temp `$HOME` (ADR-0075). Every fixture that plants a
/// file where afkd will look for it goes through these rather than re-deriving the layout,
/// so the split lives in one place on the test side too.
pub(crate) fn config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("afkd")
}

/// afkd's state directory under a temp `$HOME` — lock, socket, `claims.json`,
/// `daemon.log[.old]` and the run corpus under `runs/`.
pub(crate) fn state_dir(home: &Path) -> PathBuf {
    home.join(".local").join("state").join("afkd")
}

/// The run corpus root under a temp `$HOME` — `<state dir>/runs`.
pub(crate) fn runs_root(home: &Path) -> PathBuf {
    state_dir(home).join("runs")
}

/// The live run root under a temp `$HOME` — `<temp root>/afkd/runs`, where a run of the
/// default `keep_runs on_fail` lives while it runs. A clean run is deleted from it and a
/// failed or parked one is moved to [`runs_root`].
pub(crate) fn live_runs_root(home: &Path) -> PathBuf {
    temp_root(home).join("afkd").join("runs")
}

/// The `$TMPDIR` every spawn pins under a temp `$HOME` — `<home>/tmp`, created here, since
/// afkd makes temp files under it. A run that keeps no dir of its own runs under its
/// `afkd/runs/`, the live run root, until it ends.
pub(crate) fn temp_root(home: &Path) -> PathBuf {
    let temp = home.join("tmp");
    std::fs::create_dir_all(&temp).expect("create the pinned $TMPDIR");
    temp
}

/// The daemon's v2 entry file under a temp `$HOME` — `<config dir>/daemon.afk`.
pub(crate) fn daemon_afk(home: &Path) -> PathBuf {
    config_dir(home).join("daemon.afk")
}

/// The daemon log under a temp `$HOME` — `<state dir>/daemon.log` (ADR-0065).
pub(crate) fn daemon_log(home: &Path) -> PathBuf {
    state_dir(home).join("daemon.log")
}

/// The installed-plugin root under a temp `$HOME` — `<config dir>/plugins` (ADR-0082 §9).
pub(crate) fn plugins_root(home: &Path) -> PathBuf {
    config_dir(home).join("plugins")
}

/// Remove **every** anchor afkd reads except the `$HOME` the caller pins (ADR-0075), so a
/// developer with `$AFKD_HOME` or any `$XDG_*_HOME` exported still gets a suite that
/// resolves — and writes — inside its temp dir. Every spawn helper in this module routes
/// through it.
///
/// afkd never builds the plugin, so nothing it spawns runs cargo: the harness builds the
/// binary itself, in the gate's `built_binary`, before anything is installed.
pub(crate) fn clear_layout_env(cmd: &mut Command) -> &mut Command {
    cmd.env_remove("AFKD_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
}

/// Arm `PR_SET_PDEATHSIG(SIGKILL)` on `cmd` so the **kernel** SIGKILLs the spawned
/// daemon the moment its spawning *thread* exits — the backstop for the abnormal
/// deaths the [`Daemon`] `Drop` guard cannot reach (a SIGKILLed or orphaned test
/// binary never unwinds, so its `Drop` never runs).
///
/// Two subtleties a future reader should not "fix":
///
/// - **Fires on spawning-*thread* exit, not process exit.** On the orderly path that
///   thread is the test's own body, which ends *after* `Drop` or a reap has
///   already reaped — so pdeathsig only ever bites the abnormal deaths, which is
///   exactly its job. It does not replace the `Drop` guard; it backstops it.
/// - **Survives the child's `execve` of the installed `afkd`.** `execve` clears the
///   pdeathsig disposition only for set-uid / set-gid / file-capability images; an
///   `afkd` install is none of those, so the arming outlives the exec.
fn arm_pdeathsig(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before `execve`, so it must be
    // async-signal-safe — a single `prctl` is. It never touches the parent's memory.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
}

/// A spawned real `afkd` process that **kills and reaps itself on `Drop`** —
/// including on unwind. **The rule this type exists to enforce: a test that spawns a
/// real process owns its lifetime, and must tear it down in `Drop`.**
///
/// Rust's `std::process::Child` does *not* kill on drop, so a bare `Child` held by a
/// **panicking** — or early-returning, or timed-out — test leaks a daemon that outlives the
/// run, and with it the plugin child it started.
///
/// ## Tearing down the whole tree, not just the daemon
///
/// The daemon puts every child it spawns in that child's **own** process group and reaps
/// them only on the **forced** shutdown: the *second* interrupt during the drain. So `Drop`
/// **escalates**: a first `SIGINT` for a graceful drain, then a second `SIGINT` to force
/// the reap of the child groups (the plugin, a `run_cmd`), and finally a `SIGKILL` floor so
/// a wedged daemon can never linger. On the normal path the guard is already emptied by
/// [`StreamingDaemon::reap`], so `Drop` no-ops.
pub(crate) struct Daemon(Option<Child>);

/// How long `Drop` waits for the first `SIGINT`'s graceful drain before forcing, and
/// then for the forced reap before the `SIGKILL` floor. Only ever paid on the leak path.
const DRAIN_GRACE: Duration = Duration::from_secs(5);

impl Daemon {
    /// Wrap a freshly spawned child so it is killed and reaped on drop.
    pub(crate) fn new(child: Child) -> Self {
        Self(Some(child))
    }

    /// Consume the guard, handing back the raw `Child` — for a reap that takes ownership
    /// and waits on it itself ([`StreamingDaemon::reap`]). The emptied guard's later `Drop`
    /// is a no-op.
    pub(crate) fn into_child(mut self) -> Child {
        self.0.take().expect("Daemon child already taken")
    }
}

impl Deref for Daemon {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.0.as_ref().expect("Daemon child already taken")
    }
}

impl DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("Daemon child already taken")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return; // consumed on the normal path (into_child)
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let pid = child.id() as libc::pid_t;
        // SAFETY: `kill` with a live child pid and a valid signal number.
        unsafe { libc::kill(pid, libc::SIGINT) }; // graceful drain
        if reap_within(&mut child, DRAIN_GRACE) {
            return;
        }
        // The daemon did not drain: a second SIGINT forces the quit, which reaps its
        // tracked child groups (the plugin, `run_cmd`).
        unsafe { libc::kill(pid, libc::SIGINT) };
        if reap_within(&mut child, DRAIN_GRACE) {
            return;
        }
        // Floor: SIGKILL the daemon itself so it can never linger, then reap it.
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Poll `child.try_wait()` to `budget`, reaping and returning `true` as soon as it
/// exits; `false` if the deadline passes first. No thread is spawned (this runs inside
/// `Drop`), and a reaped child leaves no zombie behind.
fn reap_within(child: &mut Child, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One `afk` command, `args` whole (`install <path>`), run to completion with `$HOME` and
/// `$TMPDIR` pinned under `dir` and every other anchor cleared.
pub(crate) fn run_subcommand_args(dir: &Path, args: &[&str]) -> Output {
    run_subcommand_env(dir, args, &[])
}

/// [`run_subcommand_args`] with `vars` set in its environment too: what a config's
/// `env.get(…)` reads at load.
pub(crate) fn run_subcommand_env(dir: &Path, args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(afk_path());
    clear_layout_env(&mut cmd)
        .current_dir(dir)
        .env("HOME", dir)
        .env("TMPDIR", temp_root(dir))
        .envs(vars.iter().copied())
        .args(args)
        .output()
        .expect("run afk command")
}

/// A headless daemon whose **stderr is streamed** into a shared buffer while it runs, and
/// folded back into the collected [`Output`] by [`reap`](Self::reap). The inner [`Daemon`]
/// still guards the child on drop, so a panicking test before `reap` does not leak it.
pub(crate) struct StreamingDaemon {
    child: Daemon,
    stderr: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl StreamingDaemon {
    /// Send `signum` to the daemon — `libc::SIGINT` for the graceful drain.
    pub(crate) fn signal(&self, signum: libc::c_int) {
        // SAFETY: `kill` with a live child pid and a valid signal number.
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, signum);
        }
    }

    /// The daemon's stderr so far, lossily decoded. A plugin's own stderr is relayed here
    /// and never reaches `daemon.log`, so a wait that fails mid-run reads it off this.
    pub(crate) fn stderr_so_far(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().expect("stderr buffer")).into_owned()
    }

    /// Wait for the daemon to exit within `budget`, collecting its output, and SIGKILL it
    /// and fail when it does not. stderr was streamed out of the child (so
    /// `wait_with_output` sees none), so the streamed bytes are folded back into the
    /// returned [`Output`].
    pub(crate) fn reap(mut self, budget: Duration) -> Output {
        let child = self.child.into_child();
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let mut out = match rx.recv_timeout(budget) {
            Ok(res) => res.expect("collect child output"),
            Err(_) => {
                let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
                panic!("afkd (pid {pid}) did not exit within {budget:?}");
            }
        };
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        out.stderr = self.stderr.lock().expect("stderr buffer").clone();
        out
    }
}

/// A bare, headless `afkd` (the daemon, never a command) under the pinned `$HOME` and
/// `$TMPDIR`: stdin on `/dev/null`, stdout piped, stderr streamed into a [`StreamingDaemon`],
/// and the child held in a [`Daemon`] so it dies with the test.
pub(crate) fn spawn_headless_streaming(dir: &Path, args: &[&str]) -> StreamingDaemon {
    let mut cmd = Command::new(afkd_path());
    clear_layout_env(&mut cmd)
        .current_dir(dir)
        .env("HOME", dir)
        .env("TMPDIR", temp_root(dir))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    arm_pdeathsig(&mut cmd);
    let mut daemon = Daemon::new(cmd.spawn().expect("spawn afkd (headless)"));
    let mut pipe = daemon.stderr.take().expect("headless stderr is piped");
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let reader_buf = Arc::clone(&stderr);
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break, // EOF (child exited) or a read error: end the thread.
                Ok(n) => reader_buf
                    .lock()
                    .expect("stderr buffer")
                    .extend_from_slice(&buf[..n]),
            }
        }
    });
    StreamingDaemon {
        child: daemon,
        stderr,
        reader: Some(reader),
    }
}

/// Poll `ready` every 50 ms until it holds, failing with `what` and `dump()` when it does not
/// within `budget`. Every wait of a leg that holds a daemon to a board goes through this, so
/// none can hang, and a failure says what the board, the daemons and their logs held.
pub(crate) fn wait_for(
    budget: Duration,
    what: &str,
    ready: impl Fn() -> bool,
    dump: impl Fn() -> String,
) {
    let deadline = Instant::now() + budget;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "{what} within {budget:?}\n{}",
            dump()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A loopback server that answers every request `200` with the same body, and **counts** and
/// records each request that reaches it: the stand-in for the plugin name index on afkd.sh
/// (ADR-0082 §11) and for the forge's release asset, so a leg can say each was asked once and
/// for what. Stopped by its own [`Drop`], so no thread outlives the test.
pub(crate) struct Loopback {
    /// Its address, `http://127.0.0.1:<port>`, which any path is answered under.
    pub(crate) base: String,
    /// The port, so [`Drop`] can wake the accept.
    port: u16,
    /// The request line of each request, `GET /<path> HTTP/1.1`, in order.
    requests: Arc<Mutex<Vec<String>>>,
    /// Set by [`Drop`] before the wake-up connection.
    stop: Arc<AtomicBool>,
    /// The accept loop.
    server: Option<JoinHandle<()>>,
}

impl Loopback {
    /// The request line of each request so far, in order.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("the request lines").clone()
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // `accept` blocks, so the flag alone would never be read. One connection wakes it.
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// Serve `body` as `kind` on loopback, under any path: an index's `application/json`, as the
/// deployed site serves `/plugins.json`, or a release's `application/gzip`, as the forge serves
/// an asset.
pub(crate) fn serve(kind: &str, body: Vec<u8>) -> Loopback {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let (seen, flag) = (Arc::clone(&requests), Arc::clone(&stop));
    let server = std::thread::spawn(move || {
        while let Ok((mut socket, _)) = listener.accept() {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            let mut request = [0u8; 2048];
            let read = socket.read(&mut request).unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..read]).into_owned();
            let line = text.lines().next().unwrap_or_default().to_string();
            seen.lock().expect("the request lines").push(line);
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(&body);
            let _ = socket.flush();
        }
    });
    Loopback {
        base: format!("http://127.0.0.1:{port}"),
        port,
        requests,
        stop,
        server: Some(server),
    }
}
