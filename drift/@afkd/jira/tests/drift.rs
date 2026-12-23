//! The gate that holds the **shipped `@afkd/jira` plugin** — a manifest v2 provider whose one
//! kind, `issue`, is its main one, written `service(jira)`, shipped as a finished binary — to
//! a real afkd: the `afk` and `afkd` first on `PATH`, never a build ([`afk_path`],
//! [`afkd_path`]).
//!
//! - The **install** leg installs the tree the release holds and runs one issue through it on
//!   a real daemon, every slot passed the `jira.Site` the service's settings build: `on_claim`
//!   moving the issue with `move_issue`, the run reading the fields of the issue's handle and
//!   attaching a file with `create_attachment`, and `on_done` commenting with
//!   `create_comment` and moving the issue to Done.
//! - The **refusal** leg starts a daemon on a `url` the plugin refuses at arming, and reads
//!   the refusal naming the kind `issue` of `@afkd/jira` in the daemon's report.
//! - The **one call** leg calls each action on the installed binary as a child started for
//!   that one call, with no `hello`. No afkd drives it: an issue's handle comes only from a
//!   claim, so a config has no way to call an action from outside its `service(jira)`.
//! - The **README** leg validates every `conf` fence of the plugin's README against the
//!   installed release, with every variable the fences read set by [`CONFIG_ENV`].
//!
//! The Jira is the plugin's own loopback fake ([`fake`]), which holds every request to
//! Atlassian's OpenAPI document: each leg that reaches it ends with no fault. No leg touches
//! a network, every wait is bounded, and every daemon is held in a [`Daemon`].

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::fake::{adf, FakeJira, ADA, BASE_URL, EMAIL, TOKEN};
use common::*;
use serde_json::{json, Value};
use tempfile::TempDir;

/// The plugin's name, as the manifest spells it and afkd places it.
const NAME: &str = "@afkd/jira";

/// The plugin's root, the directory `afk install` takes.
fn plugin_root() -> PathBuf {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../@afkd/jira");
    std::fs::canonicalize(root).expect("the shipped plugin resolves")
}

/// The plugin's binary, built once the way the release builds it, for this host rather than
/// musl.
fn built_binary() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let status = Command::new("cargo")
            .args(["build", "--release", "--locked", "--quiet"])
            .current_dir(plugin_root())
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .status()
            .expect("run cargo");
        assert!(status.success(), "the plugin builds");
        plugin_root().join("target/release/afkd-jira")
    })
}

/// Stage the release `tools/pack-release` packs under `dst`, and return the staged root.
fn stage(dst: &Path) -> PathBuf {
    let status = Command::new(plugin_root().join("../../tools/pack-release"))
        .arg("jira")
        .arg(dst)
        .arg(built_binary())
        .status()
        .expect("run tools/pack-release");
    assert!(status.success(), "tools/pack-release jira");
    dst.join("afkd-jira")
}

/// The name of every entry of `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("a directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// `afk install <root>` into `home`, failing the leg unless the plugin is placed.
fn install(home: &Path, root: &Path) {
    let out = run_subcommand_args(home, &["install", &root.display().to_string()]);
    assert!(
        out.status.success(),
        "`afk install {}` failed ({:?}):\n{}{}",
        root.display(),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        plugins_root(home).join(NAME).is_dir(),
        "the install placed {NAME}"
    );
}

/// A fresh `$HOME` with the release installed.
fn installed() -> TempDir {
    let home = TempDir::new().expect("tempdir");
    let stage_dir = TempDir::new().expect("tempdir");
    install(home.path(), &stage(stage_dir.path()));
    home
}

/// The claimed issue's title, description and question: wide glyphs, an emoji and quotes.
const TITLE: &str = "修复 the retry storm 🚨 — \"backoff\" resets";
const BODY: &str = "Retries pile up after a 502 — \"backoff\" 🚨";
const ASK: &str = "看起来不对 — it resets on every 401";

/// The files, under the service's work dir, its slots write to.
const CLAIMED: &str = "claimed.txt";
const FIELDS: &str = "fields.txt";
const DESCRIPTION: &str = "description.md";
const REPORT: &str = "report.md";
const DONE: &str = "done.txt";

/// How long a claim, a run or a finish may take: it bounds a failure.
const BUDGET: Duration = Duration::from_secs(30);

/// The service that drives the issue `OPS-1` of the site at `url`, `home` its work dir. The
/// run holds until the test creates `release`, so the claim can be seen. It keeps every run,
/// so that the test can count them.
fn service(home: &Path, url: &str) -> String {
    format!(
        r#"import "afkd"
import "@afkd/jira"

widgets :: service(jira) {{
  url        "{url}"
  email      "{EMAIL}"
  token      "{TOKEN}"
  project    "OPS"
  claim_from "To Do"
  keep_runs  Always

  on_claim proc(site: jira.Site, issue: jira.Issue) {{
    $ echo claimed #{{issue.status}} >> {CLAIMED}
    match jira.move_issue(site, issue, "In Progress") {{
      Ok(_) => {{ }}
      Err(e) => fail("jira.move_issue: #{{e.message}}")
    }}
  }}
  on_done proc(run: afkd.Run, site: jira.Site, issue: jira.Issue, outcome: afkd.Outcome) {{
    match jira.create_comment(site, issue, "landed #{{issue.title}} ✅") {{
      Ok(_) => {{ }}
      Err(e) => fail("jira.create_comment: #{{e.message}}")
    }}
    match jira.move_issue(site, issue, "Done") {{
      Ok(_) => {{ }}
      Err(e) => fail("jira.move_issue: #{{e.message}}")
    }}
    $ echo done #{{issue.id}} >> {DONE}
  }}

  work_dir "{home}"
  on_run proc(run: afkd.Run, site: jira.Site, issue: jira.Issue) {{
    $ i=0; until [ -f release ] || [ $i -ge 600 ]; do sleep 0.1; i=$((i+1)); done
    $ echo project #{{issue.project}} >> {FIELDS}
    $ echo title #{{issue.title}} >> {FIELDS}
    $ echo url #{{issue.url}} >> {FIELDS}
    $ echo status #{{issue.status}} >> {FIELDS}
    $ echo type #{{issue.type}} >> {FIELDS}
    $ echo priority #{{issue.priority ?? "none"}} >> {FIELDS}
    $ echo assignee #{{issue.assignee ?? "none"}} >> {FIELDS}
    $ echo parent #{{issue.parent ?? "none"}} >> {FIELDS}
    for label in issue.labels {{
      $ echo label #{{label}} >> {FIELDS}
    }}
    $ printf %s #{{issue.description}} > {DESCRIPTION}
    $ echo report > {REPORT}
    match jira.create_attachment(site, issue, "{home}/{REPORT}") {{
      Ok(_) => {{ }}
      Err(e) => fail("jira.create_attachment: #{{e.message}}")
    }}
  }}
}}
"#,
        home = home.display()
    )
}

/// Write `config` as `home`'s main config.
fn write_config(home: &Path, config: &str) {
    let conf = daemon_afk(home);
    std::fs::create_dir_all(conf.parent().expect("has parent")).expect("mk the config dir");
    std::fs::write(&conf, config).expect("write the config");
}

/// The variables the README's configs read from the daemon's environment.
const CONFIG_ENV: &[(&str, &str)] = &[("JIRA_API_TOKEN", TOKEN)];

/// `afk validate` over `home`'s config, with [`CONFIG_ENV`] set: the exit code and the
/// report.
fn validate(home: &Path) -> (Option<i32>, String) {
    let out = run_subcommand_env(home, &["validate"], CONFIG_ENV);
    (
        out.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// The service's run dirs, the kept ones and the ones in flight, each name once.
fn run_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in [runs_root(home), live_runs_root(home)] {
        for entry in std::fs::read_dir(root.join("widgets"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !dirs
                .iter()
                .any(|dir| dir.file_name() == Some(&entry.file_name()))
            {
                dirs.push(entry.path());
            }
        }
    }
    dirs
}

/// The text of each comment on `OPS-1`.
fn comments(jira: &FakeJira) -> Vec<String> {
    jira.issue("OPS-1")
        .comments
        .iter()
        .map(|c| c.text())
        .collect()
}

/// Whether `OPS-1` holds a claim comment.
fn claimed(jira: &FakeJira) -> bool {
    comments(jira)
        .iter()
        .any(|text| text.starts_with("[afkd-claim]"))
}

/// Read `path` whole, naming it when it is missing.
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Poll `ready` to [`BUDGET`], failing with `what` and everything a failed wait needs to say.
fn wait_for(
    home: &Path,
    jira: &FakeJira,
    daemon: &StreamingDaemon,
    what: &str,
    ready: impl Fn() -> bool,
) {
    let deadline = Instant::now() + BUDGET;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "{what} within {BUDGET:?}\nissue: {:?}\nfaults: {:?}\nrun dirs: {:?}\n\
             daemon.log:\n{}\ndaemon stderr:\n{}",
            jira.issue("OPS-1"),
            jira.faults(),
            run_dirs(home),
            std::fs::read_to_string(daemon_log(home)).unwrap_or_default(),
            daemon.stderr_so_far()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn install_leg_places_the_plugin_and_runs_one_issue_through_it() {
    let home = TempDir::new().expect("tempdir");
    let home = home.path();
    let stage_dir = TempDir::new().expect("tempdir");
    let staged = stage(stage_dir.path());
    assert_eq!(
        entries(&staged),
        [
            "LICENSE-APACHE",
            "LICENSE-MIT",
            "afkd-jira",
            "afkd-plugin.toml"
        ],
        "the release holds the manifest, the binary and the licence texts, and nothing else"
    );
    install(home, &staged);
    let placed = plugins_root(home).join(NAME);
    assert_eq!(entries(&placed), entries(&staged));
    let mode = std::fs::metadata(placed.join("afkd-jira"))
        .expect("the install placed the binary")
        .permissions()
        .mode();
    assert!(mode & 0o111 != 0, "the binary is executable");

    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", TITLE);
    jira.edit("OPS-1", |issue| {
        issue.description = adf(BODY);
        issue.labels = vec!["afkd/ready".into(), "väntar-på-svar".into()];
    });
    jira.seed_comment("OPS-1", ADA, ASK, Duration::from_secs(1800));
    write_config(home, &service(home, &jira.url()));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home);
    wait_for(home, &jira, &daemon, "the issue is claimed", || {
        claimed(&jira) && home.join(CLAIMED).exists()
    });
    let brief = || {
        run_dirs(home)
            .into_iter()
            .find(|dir| {
                dir.file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with("-unit-OPS-1-1"))
            })
            .map(|dir| dir.join("task/README.md"))
            .filter(|task| task.metadata().is_ok_and(|meta| meta.len() > 0))
    };
    wait_for(home, &jira, &daemon, "the issue's run starts", || {
        brief().is_some()
    });
    let task = read(&brief().expect("waited for"));
    let asked = format!("**Ada Lovelace:** {ASK}");
    for part in [TITLE, BODY, &asked] {
        assert!(
            task.contains(part),
            "task/README.md carries {part:?}:\n{task}"
        );
    }

    std::fs::write(home.join("release"), "").expect("release the run");
    let landed = format!("landed {TITLE} ✅");
    wait_for(home, &jira, &daemon, "the issue is finished", || {
        !claimed(&jira) && comments(&jira).contains(&landed) && home.join(DONE).exists()
    });
    assert_eq!(comments(&jira), [ASK.to_string(), landed]);
    let issue = jira.issue("OPS-1");
    assert_eq!(issue.status, "Done");
    assert_eq!(
        issue.attachments,
        [(REPORT.to_string(), b"report\n".to_vec())]
    );
    assert_eq!(run_dirs(home).len(), 1, "one run, never claimed again");
    assert_eq!(read(&home.join(CLAIMED)), "claimed To Do\n");
    assert_eq!(read(&home.join(DONE)), "done OPS-1\n");
    assert_eq!(read(&home.join(DESCRIPTION)), BODY);
    assert_eq!(
        read(&home.join(FIELDS)),
        format!(
            "project OPS\ntitle {TITLE}\nurl {BASE_URL}/browse/OPS-1\nstatus To Do\n\
             type Task\npriority Medium\nassignee none\nparent none\nlabel afkd/ready\n\
             label väntar-på-svar\n"
        )
    );

    daemon.signal(libc::SIGINT);
    let out = daemon.reap(Duration::from_secs(10));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the daemon drains clean ({:?}):\n{stderr}",
        out.status
    );
    assert!(!stderr.contains(TOKEN), "{stderr}");
    assert_eq!(jira.faults(), Vec::<String>::new());
}

/// A gateway url with no cloud id is text like any other to afkd, so the config validates, and
/// the plugin refuses it at arming.
#[test]
fn refusal_leg_names_the_kind_in_the_daemons_report() {
    let home = installed();
    let home = home.path();
    write_config(home, &service(home, "https://api.atlassian.com"));
    let (code, report) = validate(home);
    assert_eq!(code, Some(0), "the service validates:\n{report}");

    let daemon = spawn_headless_streaming(home);
    let name = "trigger kind `issue` is provided by plugin `@afkd/jira`";
    let sentence = "trigger issue: setting `url`";
    let reported = || {
        format!(
            "{}\n{}",
            std::fs::read_to_string(daemon_log(home)).unwrap_or_default(),
            daemon.stderr_so_far()
        )
    };
    let deadline = Instant::now() + BUDGET;
    while !(reported().contains(name) && reported().contains(sentence)) {
        assert!(
            Instant::now() < deadline,
            "the report names {name} and carries {sentence:?} within {BUDGET:?}:\n{}",
            reported()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon.signal(libc::SIGINT);
    daemon.reap(Duration::from_secs(10));
}

/// Call the action `action` with `args` on a child of `exec` started for this one call, and
/// return its one reply.
fn once(exec: &Path, action: &str, args: Value) -> Value {
    let child = Command::new(exec)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn the installed plugin");
    let mut child = Daemon::new(child);
    let request = json!({ "call": "call", "proto": 2, "action": action, "args": args });
    let mut stdin = child.stdin.take().expect("piped stdin");
    writeln!(stdin, "{request}").expect("write the call");
    drop(stdin);
    let child = child.into_child();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()));
    let out = rx
        .recv_timeout(BUDGET)
        .expect("the child exits")
        .expect("collect its output");
    assert!(out.status.success(), "{:?}", out.status);
    serde_json::from_slice(&out.stdout).expect("one JSON reply")
}

#[test]
fn one_call_leg_each_action_works_with_no_hello() {
    let home = installed();
    let exec = plugins_root(home.path()).join(NAME).join("afkd-jira");
    let jira = FakeJira::start();
    let id = jira.seed_issue("OPS-1", "To Do", TITLE);
    let file = home.path().join(REPORT);
    std::fs::write(&file, "report").expect("write the file");
    let issue = json!({ "id": "OPS-1", "key": format!("jira:{}/{id}#1", jira.url()) });
    let call = |action: &str, param: &str, value: &str| {
        let mut args = json!({ "site": jira.site(), "issue": issue });
        args[param] = json!(value);
        once(&exec, action, args)
    };
    let ok = json!({ "ok": true });
    assert_eq!(call("create_comment", "body", ASK), ok);
    assert_eq!(call("move_issue", "status", "In Review"), ok);
    assert_eq!(
        call("create_attachment", "file", file.to_str().expect("UTF-8")),
        ok
    );
    let issue = jira.issue("OPS-1");
    assert_eq!(comments(&jira), [ASK]);
    assert_eq!(issue.status, "In Review");
    assert_eq!(
        issue.attachments,
        [(REPORT.to_string(), b"report".to_vec())]
    );
    assert_eq!(jira.faults(), Vec::<String>::new());
}

/// The README's `conf` fences, each with the line its opener sits on.
fn conf_fences(readme: &str) -> Vec<(usize, String)> {
    let mut fences = Vec::new();
    let mut open: Option<(usize, Vec<&str>)> = None;
    for (at, line) in readme.lines().enumerate() {
        match open.as_mut() {
            None if line == "```conf" => open = Some((at + 1, Vec::new())),
            None => {}
            Some(_) if line == "```" => {
                let (opened, body) = open.take().expect("open");
                fences.push((opened, body.join("\n") + "\n"));
            }
            Some((_, body)) => body.push(line),
        }
    }
    assert!(open.is_none(), "every conf fence in the README closes");
    fences
}

#[test]
fn every_readme_conf_fence_validates() {
    let readme = read(&plugin_root().join("README.md"));
    let fences = conf_fences(&readme);
    assert!(!fences.is_empty(), "the README carries conf fences");
    let home = installed();
    for (line, fence) in &fences {
        write_config(home.path(), fence);
        let (code, report) = validate(home.path());
        assert_eq!(
            code,
            Some(0),
            "the fence at README line {line} validates:\n{fence}\n{report}"
        );
    }
}
