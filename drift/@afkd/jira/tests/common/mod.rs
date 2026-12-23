//! The harness the drift gate drives afkd through. Every command (`install`, `validate`)
//! runs the `afk` first on `PATH` ([`afk_path`]) and the daemon runs the `afkd` first on
//! `PATH` ([`afkd_path`]), each with `$HOME` pinned to a temp dir and `$TMPDIR` pinned under
//! it ([`temp_root`]), so nothing here builds afkd or reaches the operator's own daemon. It
//! is `@afkd/linear`'s gate's harness, copied rather than shared.
//!
//! The Jira the plugin talks to is [`fake`], the stateful loopback fake the plugin's own
//! suites run against — included from the plugin's tree, never copied, so the two cannot
//! come to disagree about what Jira does. It holds every request and reply to Atlassian's
//! OpenAPI document, so a leg here is a conformance check of what a real daemon made the plugin
//! send.
//!
//! ## No hangs on failure
//!
//! Every wait is bounded, and every real spawn is held in a [`Daemon`] that kills and reaps it
//! on drop, so a failing leg fails loudly rather than hanging the test binary or leaking an
//! afkd that outlives the run.

#[path = "../../../../../@afkd/jira/tests/common/fake.rs"]
pub mod fake;

use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The first executable `name` on `PATH`. It is never built here — a plugin is checked
/// against the afkd it will meet — so a host without one fails every leg that needs it, and
/// says which binary is missing.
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

/// The `afk` this gate runs every command through.
pub(crate) fn afk_path() -> PathBuf {
    on_path("afk")
}

/// The `afkd` this gate runs the daemon from. It takes no command.
pub(crate) fn afkd_path() -> PathBuf {
    on_path("afkd")
}

/// afkd's config directory under a temp `$HOME`.
pub(crate) fn config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("afkd")
}

/// afkd's state directory under a temp `$HOME`.
pub(crate) fn state_dir(home: &Path) -> PathBuf {
    home.join(".local").join("state").join("afkd")
}

/// The run corpus root under a temp `$HOME`.
pub(crate) fn runs_root(home: &Path) -> PathBuf {
    state_dir(home).join("runs")
}

/// The live run root under a temp `$HOME`, where a run lives while it runs.
pub(crate) fn live_runs_root(home: &Path) -> PathBuf {
    temp_root(home).join("afkd").join("runs")
}

/// The `$TMPDIR` every spawn pins under a temp `$HOME`, created here, since afkd makes temp
/// files under it.
pub(crate) fn temp_root(home: &Path) -> PathBuf {
    let temp = home.join("tmp");
    std::fs::create_dir_all(&temp).expect("create the pinned $TMPDIR");
    temp
}

/// The daemon's entry file under a temp `$HOME`.
pub(crate) fn daemon_afk(home: &Path) -> PathBuf {
    config_dir(home).join("daemon.afk")
}

/// The daemon log under a temp `$HOME`.
pub(crate) fn daemon_log(home: &Path) -> PathBuf {
    state_dir(home).join("daemon.log")
}

/// The installed-plugin root under a temp `$HOME`.
pub(crate) fn plugins_root(home: &Path) -> PathBuf {
    config_dir(home).join("plugins")
}

/// Remove every anchor afkd reads except the `$HOME` the caller pins, so a developer with
/// `$AFKD_HOME` or any `$XDG_*_HOME` exported still gets a suite that resolves — and writes —
/// inside its temp dir.
fn clear_layout_env(cmd: &mut Command) -> &mut Command {
    cmd.env_remove("AFKD_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
}

/// Have the kernel SIGKILL the spawned daemon when its spawning thread exits, for a test
/// binary that dies without unwinding and so never drops its [`Daemon`].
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

/// A spawned real process that kills and reaps itself on `Drop`, including on unwind.
///
/// The daemon puts every child it spawns in that child's own process group and reaps them
/// only on the forced shutdown, the second interrupt during the drain. So `Drop` escalates:
/// a `SIGINT` for a graceful drain, a second to force the reap of the child groups, and a
/// `SIGKILL` so a wedged daemon can never linger.
pub(crate) struct Daemon(Option<Child>);

/// How long `Drop` waits for each `SIGINT` before it escalates.
const DRAIN_GRACE: Duration = Duration::from_secs(5);

impl Daemon {
    /// Wrap a freshly spawned child so it is killed and reaped on drop.
    pub(crate) fn new(child: Child) -> Self {
        Self(Some(child))
    }

    /// Hand back the raw `Child`, for a reap that waits on it itself.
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
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let pid = child.id() as libc::pid_t;
        // SAFETY: `kill` with a live child pid and a valid signal number.
        unsafe { libc::kill(pid, libc::SIGINT) };
        if reap_within(&mut child, DRAIN_GRACE) {
            return;
        }
        // SAFETY: as above.
        unsafe { libc::kill(pid, libc::SIGINT) };
        if reap_within(&mut child, DRAIN_GRACE) {
            return;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Reap `child` if it exits within `budget`.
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

/// One `afk` command, run to completion with `$HOME` and `$TMPDIR` pinned under `dir`.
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

/// A headless daemon whose stderr is streamed into a shared buffer while it runs, and folded
/// back into the collected [`Output`] by [`reap`](Self::reap).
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

    /// The daemon's stderr so far. A plugin's own stderr is relayed here and never reaches
    /// `daemon.log`.
    pub(crate) fn stderr_so_far(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().expect("stderr buffer")).into_owned()
    }

    /// Wait for the daemon to exit within `budget`, collecting its output, and SIGKILL it
    /// and fail when it does not.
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

/// A headless `afkd` under the pinned `$HOME` and `$TMPDIR`: stdin on `/dev/null`, stdout
/// piped, stderr streamed, and the child held in a [`Daemon`] so it dies with the test.
pub(crate) fn spawn_headless_streaming(dir: &Path) -> StreamingDaemon {
    let mut cmd = Command::new(afkd_path());
    clear_layout_env(&mut cmd)
        .current_dir(dir)
        .env("HOME", dir)
        .env("TMPDIR", temp_root(dir))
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
                Ok(0) | Err(_) => break,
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
