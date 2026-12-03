//! The wire contract suite: the real `afkd-gitea` exec, spoken to exactly as afkd speaks
//! to it (`docs/plugins.md`, "The trigger protocol"), against a stateful fake Gitea
//! reached through the kind's own `base_url`. No afkd is involved.
//!
//! Every leg ends by closing stdin and holding the child to the wire's discipline — a
//! clean exit, one reply line per request, nothing else on stdout
//! ([`Plugin::finish`](common::Plugin::finish)) — so a diagnostic that strayed onto
//! stdout fails whichever leg wrote it.

mod common;

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use common::fake::{FakeGitea, TOKEN};
use common::{Plugin, TempDir, MAX_LINE};

/// The token's login: non-ASCII and bracketed, as the built-in's own fixtures are.
const ME: &str = "björn-öst[bot]";
const REPO: &str = "acme/widgets";
const TITLE: &str = "修复 the retry storm 🚨";
const BODY: &str = "The client retries forever once the token expires.\n\n\
                    ```rust\nlet backoff = Duration::ZERO;\n```\n\n— reported by 陳大文";

/// A repo with issue #7 up for grabs, and the label [`on_claim`] adds defined.
fn forge() -> FakeGitea {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    fake.issue(REPO, 7, TITLE, BODY, &["afkd/ready"], &[]);
    fake
}

/// A full `issue` block, lowered to JSON as afkd lowers it: every value a string — and
/// afkd's own two keys along for the ride. The hooks never cross here; afkd runs them.
fn settings(fake: &FakeGitea) -> Value {
    json!({
        "base_url": fake.base_url(),
        "repo": REPO,
        "token": TOKEN,
        "source_label": "afkd/ready",
        "every": "30s",
        "max_attempts": "1",
    })
}

/// The `finish` envelope's facts, as afkd writes them.
fn facts(signal: &str, reason: Option<&str>) -> Value {
    json!({"signal": signal, "reason": reason, "duration_ms": 168000, "cost": 0.4217,
           "turns": null, "tokens": null, "run_name": "260925-095800-unit-7-1"})
}

/// The `on_claim` afkd runs after a `poll` hands `unit` over, for a config whose slot is
/// `gitea.assign_me(issue)` then `gitea.add_label(issue, "afkd/working")` — or, on the
/// pr kind, the same under its own names, `gitea.pr_assign_me(pr)` and so on: one
/// `call` per action.
fn on_claim(plugin: &mut Plugin, unit: &Value) {
    let prefix = match plugin.kind() {
        "issue" => String::new(),
        kind => format!("{kind}_"),
    };
    for (verb, args) in [
        ("assign_me", json!({})),
        ("add_label", json!({"label": "afkd/working"})),
    ] {
        let action = format!("{prefix}{verb}");
        assert_eq!(
            plugin.act(&action, args, unit),
            json!({"ok": true}),
            "{action}: {}",
            plugin.stderr()
        );
    }
}

fn finish(plugin: &mut Plugin, unit: &Value, outcome: &str, facts: Value) -> Value {
    plugin.call(
        json!({"call": "finish", "id": unit["id"], "key": unit["key"],
                       "outcome": outcome, "facts": facts}),
    )
}

/// How long a write queued through an outage may take to land once the forge is back:
/// the worker's first retry comes 5 s after the failure, and its second 10 s after that.
const RETRY_WAIT: Duration = Duration::from_secs(20);

/// Wait, up to [`RETRY_WAIT`], for `done` to hold — the outbox's worker landing what an
/// outage queued, on its own thread and its own clock.
fn soon(what: &str, plugin: &Plugin, done: impl Fn() -> bool) {
    let deadline = Instant::now() + RETRY_WAIT;
    while !done() {
        assert!(
            Instant::now() < deadline,
            "{what} within {RETRY_WAIT:?}; stderr: {}",
            plugin.stderr()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// The writes the forge answered from request `from` on, as `METHOD path`.
fn writes_since(fake: &FakeGitea, from: usize) -> Vec<String> {
    fake.seen()[from..]
        .iter()
        .filter(|seen| seen.method != "GET")
        .map(|seen| format!("{} {}", seen.method, seen.path))
        .collect()
}

/// The ids of the claim markers on an issue.
fn markers(fake: &FakeGitea, number: u64) -> Vec<u64> {
    fake.comments(REPO, number)
        .into_iter()
        .filter(|c| c.body.starts_with("[afkd-claim]"))
        .map(|c| c.id)
        .collect()
}

// --- hello ---

/// The accepted `hello` lists the calls the kind answers, after reading the token's login
/// off the forge — the one request `hello` makes.
#[test]
fn hello_arms_and_lists_every_call_it_answers() {
    let fake = forge();
    let mut plugin = Plugin::spawn();
    assert_eq!(
        plugin.hello("issue", settings(&fake)),
        json!({"ok": true, "proto": 2, "calls": ["release", "renew", "comments", "classify"]})
    );
    let seen: Vec<(String, String)> = fake
        .seen()
        .into_iter()
        .map(|r| (r.method, r.path))
        .collect();
    assert_eq!(seen, [("GET".to_string(), "/api/v1/user".to_string())]);
    plugin.finish();
}

/// What `hello` cannot arm with answers `ok:false`, with the problem on stderr in the
/// built-in's own sentence — a kind this plugin does not provide, a block the manifest
/// cannot refuse (for either kind), and a protocol from a later afkd.
#[test]
fn hello_refuses_what_it_cannot_arm_with() {
    let fake = forge();
    let mut both = settings(&fake);
    both["org"] = json!("acme");
    let mut pr_both = pr_settings(&fake);
    pr_both["org"] = json!("acme");
    for (kind, proto, settings, sentence) in [
        (
            "gitlab_issue",
            2,
            settings(&fake),
            "kind `gitlab_issue` is not provided by @afkd/gitea",
        ),
        (
            "gitea_issue",
            2,
            settings(&fake),
            "kind `gitea_issue` is not provided by @afkd/gitea",
        ),
        (
            "pr",
            2,
            pr_both,
            "trigger pr: setting `org`: a gitea trigger takes exactly one of `repo` or \
             `org` (both were set)",
        ),
        (
            "issue",
            2,
            both,
            "a gitea trigger takes exactly one of `repo` or `org` (both were set)",
        ),
        (
            "issue",
            1,
            settings(&fake),
            "afkd speaks plugin protocol 1, and this plugin speaks 2",
        ),
    ] {
        let mut plugin = Plugin::spawn();
        let reply = plugin
            .call(json!({"call": "hello", "proto": proto, "kind": kind, "settings": settings}));
        assert_eq!(reply, json!({"ok": false, "proto": 2}), "{kind} {proto}");
        let stderr = plugin.stderr_soon(sentence);
        assert!(stderr.contains(sentence), "{stderr}");
        assert!(stderr.starts_with("afkd-gitea: "), "{stderr}");
        plugin.finish();
    }
    assert!(fake.seen().is_empty(), "a refused hello touches no forge");
}

// --- poll ---

/// The won race hands over exactly the unit the built-in would have run: its journal key
/// and session thread, the claim-time comment ids, its identity, the four env names the
/// skill reads, and the scratch layout with the brief unframed — with every field the
/// manifest's `Issue` declares, its labels by name as the poll read them. The forge then
/// holds the claim — the marker and the gate, and nothing a hook does — until
/// `on_claim`'s calls land.
#[test]
fn a_won_race_hands_over_the_built_ins_unit() {
    let fake = forge();
    fake.issue(REPO, 7, TITLE, BODY, &["afkd/ready", "優先/high"], &[]);
    let mut plugin = Plugin::armed(settings(&fake));
    let reply = plugin.poll();
    assert_eq!(reply["fire"], true);
    let marker = markers(&fake, 7);
    assert_eq!(marker.len(), 1, "one marker, ours");
    assert_eq!(
        reply["unit"],
        json!({
            "id": "7",
            "key": format!("acme/widgets#7#{}", marker[0]),
            "fields": {
                "title": TITLE,
                "url": fake.url(REPO, 7),
                "number": 7,
                "labels": ["afkd/ready", "優先/high"],
            },
            "thread": "acme/widgets#7",
            "seen": [],
            "self": ME,
            "env": {
                "GITEA_BASE_URL": fake.base_url(),
                "GITEA_ISSUE_NUMBER": "7",
                "GITEA_REPO": REPO,
                "GITEA_TOKEN": TOKEN,
            },
            "files": [
                {"path": "task/README.md", "text": format!("{TITLE}\n\n{BODY}")},
                {"path": "task/issue/number", "text": "7"},
            ],
        })
    );

    let comments = fake.comments(REPO, 7);
    assert_eq!(comments[0].body, "[afkd-claim] owner=björn-öst[bot]");
    assert_eq!(comments[0].author, ME);
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.labels, ["afkd/ready", "優先/high", "afkd/claimed"]);
    assert!(issue.assignees.is_empty(), "the claim assigns no one");
    on_claim(&mut plugin, &reply["unit"]);
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(
        issue.labels,
        ["afkd/ready", "優先/high", "afkd/claimed", "afkd/working"]
    );
    assert_eq!(issue.assignees, [ME]);
    // Both managed labels were created, plain, before the claim.
    let managed: Vec<(String, bool)> = fake
        .labels(REPO)
        .into_iter()
        .filter(|l| l.name == "afkd/claimed" || l.name == "afkd/awaiting-reply")
        .map(|l| (l.name, l.exclusive))
        .collect();
    assert_eq!(
        managed,
        [
            ("afkd/claimed".into(), false),
            ("afkd/awaiting-reply".into(), false)
        ]
    );
    // The race is post → settle → re-read: the marker went up before the thread read.
    let seen = fake.seen();
    let post = seen
        .iter()
        .position(|r| r.method == "POST" && r.path.ends_with("/issues/7/comments"))
        .unwrap();
    assert!(seen[post + 1..]
        .iter()
        .any(|r| r.method == "GET" && r.path.ends_with("/issues/7/comments")));
    // Gitea's issues listing is asked exactly as the built-in asks it.
    let list = seen
        .iter()
        .find(|r| r.path == "/api/v1/repos/acme/widgets/issues")
        .unwrap();
    assert_eq!(
        list.query,
        [
            ("type".to_string(), "issues".to_string()),
            ("state".to_string(), "open".to_string()),
            ("labels".to_string(), String::new()),
        ]
    );
    // And the claimed issue is not claimed again.
    assert_eq!(plugin.poll(), json!({"fire": false}));
    plugin.finish();
}

/// A live rival marker posted a minute earlier out-orders ours: nothing is handed over,
/// our marker is taken back, and no status is written.
#[test]
fn a_lost_race_hands_over_nothing_and_takes_its_marker_back() {
    let fake = forge();
    fake.comment_with_id(
        424_242,
        REPO,
        7,
        "autocoder",
        "[afkd-claim] owner=autocoder",
        60,
    );
    let mut plugin = Plugin::armed(settings(&fake));
    assert_eq!(plugin.poll(), json!({"fire": false}));
    assert_eq!(
        markers(&fake, 7),
        [424_242],
        "only the rival's marker is left"
    );
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.labels, ["afkd/ready"]);
    assert!(issue.assignees.is_empty());
    plugin.finish();
}

#[test]
fn an_empty_repo_polls_idle_and_a_closed_or_claimed_issue_is_passed_over() {
    let fake = FakeGitea::start(ME);
    fake.issue(
        REPO,
        3,
        "already mine",
        "",
        &["afkd/ready", "afkd/claimed"],
        &[],
    );
    fake.issue(REPO, 4, "done", "", &["afkd/ready"], &[]);
    fake.close(REPO, 4);
    fake.issue(REPO, 5, "not for us", "", &[], &["alice"]);
    let mut plugin = Plugin::armed(settings(&fake));
    assert_eq!(plugin.poll(), json!({"fire": false}));
    assert!(
        fake.seen().iter().all(|r| r.method == "GET"),
        "an idle scan writes nothing: {:?}",
        fake.seen()
    );
    plugin.finish();
}

/// `org` scans each of the org's repos, and a bare assignment to the bot is a signal.
#[test]
fn an_org_wide_poll_claims_across_repos() {
    let fake = FakeGitea::start(ME);
    fake.org("acme", &["acme/gadgets", REPO]);
    fake.define_label(REPO, "afkd/working", false);
    fake.issue(REPO, 12, "Assigned to the bot", "", &[], &[ME]);
    let mut settings = settings(&fake);
    settings.as_object_mut().unwrap().remove("repo");
    settings["org"] = json!("acme");
    let mut plugin = Plugin::armed(settings);
    let reply = plugin.poll();
    assert_eq!(reply["unit"]["thread"], "acme/widgets#12");
    assert_eq!(reply["unit"]["env"]["GITEA_REPO"], REPO);
    // A bodyless issue briefs with its title alone.
    assert_eq!(reply["unit"]["files"][0]["text"], "Assigned to the bot");
    plugin.finish();
}

/// A definite verdict — `afkd/claimed` defined exclusive — ends the process with the
/// built-in's sentence and no reply, which afkd turns into a crashed service.
#[test]
fn an_exclusive_claim_label_ends_the_process_with_the_sentence() {
    let fake = forge();
    fake.define_label(REPO, "afkd/claimed", true);
    let mut plugin = Plugin::armed(settings(&fake));
    plugin.send(&json!({"call": "poll"}));
    let status = plugin.exit();
    assert_eq!(status.code(), Some(1));
    let stderr = plugin.stderr_soon("exclusive");
    assert!(
        stderr.contains(
            "afkd-gitea: label “afkd/claimed” on acme/widgets is an exclusive scoped label, and \
             afkd's own labels must not be"
        ),
        "{stderr}"
    );
    assert!(
        markers(&fake, 7).is_empty(),
        "the refusal preceded the claim"
    );
}

// --- the files an issue links ---

/// A PNG's signature and a NUL, a CR LF, bytes that are no UTF-8 and a `--` run: nothing a
/// text transport would hand back whole.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\xff\xfe--afkd--\r\n\x00end";

/// A PDF's header, a binary comment line and a NUL.
const PDF: &[u8] = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\r\n\0trailer\n%%EOF";

/// A claimed issue on `fake` whose body embeds a PNG and whose comment links a PDF — each as
/// Gitea writes it: the body's link relative, the comment's absolute, as an asset's
/// `browser_download_url` is — hands both over as `from` files holding the bytes exactly, in
/// the folder the plugin keeps under its `state_dir`, with the README linking each by
/// relative path; the folder is gone once the unit is finished. `base_url` is what the
/// service's block says.
fn files_leg(fake: FakeGitea, base_url: &str) {
    fake.define_label(REPO, "afkd/working", false);
    let png = fake.asset(REPO, 7, "shot.png", PNG);
    let pdf = fake.asset(REPO, 7, "report.pdf", PDF);
    fake.issue(
        REPO,
        7,
        TITLE,
        &format!("Crash on start:\n\n![shot.png]({})", fake.link(&png)),
        &["afkd/ready"],
        &[],
    );
    fake.comment(
        REPO,
        7,
        "alice",
        &format!("The report: [report.pdf]({})", fake.absolute_link(&pdf)),
        60,
    );
    let state = TempDir::new("files");
    let mut settings = settings(&fake);
    settings["base_url"] = json!(base_url);
    let mut plugin = Plugin::armed_in(settings, state.path());

    let reply = plugin.poll();
    assert_eq!(reply["fire"], true, "{}", plugin.stderr());
    let unit = &reply["unit"];
    let files = unit["files"].as_array().expect("files");
    assert_eq!(files.len(), 4, "{files:?}");
    assert_eq!(
        files[0],
        json!({"path": "task/README.md", "text": format!(
            "{TITLE}\n\nCrash on start:\n\n![shot.png](<shot.png>)\n\n## Files\n\n\
             These are linked from the issue's comments, which this brief does not carry, \
             and are downloaded beside it:\n\n- [report.pdf](<report.pdf>)\n"
        )})
    );
    assert_eq!(files[1], json!({"path": "task/issue/number", "text": "7"}));
    let mut copied = Vec::new();
    for (file, (path, bytes)) in files[2..]
        .iter()
        .zip([("task/shot.png", PNG), ("task/report.pdf", PDF)])
    {
        assert_eq!(file["path"], path);
        assert!(file.get("text").is_none(), "{file}");
        let from = std::path::PathBuf::from(file["from"].as_str().expect("a from path"));
        assert!(
            from.is_absolute() && from.starts_with(state.path()),
            "{from:?}"
        );
        assert_eq!(std::fs::read(&from).expect("the file is there"), bytes);
        copied.push(from);
    }
    // The fake answers a request without the token `401`, so each download that landed
    // above carried it.
    let downloads: Vec<String> = fake
        .seen()
        .into_iter()
        .filter(|r| r.path.contains("/attachments/"))
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(downloads.len(), 2, "{downloads:?}");
    assert!(
        downloads.iter().all(|d| d.starts_with("GET ")),
        "{downloads:?}"
    );

    assert_eq!(
        finish(&mut plugin, unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    for from in &copied {
        assert!(!from.exists(), "{from:?} is deleted at the finish");
    }
    assert_eq!(plugin.finish(), "", "nothing diagnosed");
}

#[test]
fn a_claimed_issue_hands_over_the_files_it_links() {
    let fake = FakeGitea::start(ME);
    let base_url = fake.base_url().to_string();
    files_leg(fake, &base_url);
}

/// The same under an instance served at `/gitea`: its relative link carries the sub-path, its
/// absolute one too, and `base_url` is written with a trailing slash.
#[test]
fn a_sub_path_instance_hands_over_the_files_it_links() {
    let fake = FakeGitea::start_under(ME, "/gitea");
    let base_url = format!("{}/", fake.base_url());
    files_leg(fake, &base_url);
}

/// Without a `state_dir` — an older afkd — nothing is downloaded: the links stay Gitea's,
/// and the issue is handed over whole.
#[test]
fn without_a_state_dir_the_links_stay_gitea_urls() {
    let fake = forge();
    let png = fake.asset(REPO, 7, "shot.png", PNG);
    let body = format!("![shot.png]({})", fake.link(&png));
    fake.issue(REPO, 8, "Another", &body, &["afkd/ready"], &[]);
    fake.close(REPO, 7);
    let mut plugin = Plugin::armed(settings(&fake));
    let reply = plugin.poll();
    assert_eq!(reply["fire"], true);
    assert_eq!(
        reply["unit"]["files"],
        json!([
            {"path": "task/README.md", "text": format!("Another\n\n{body}")},
            {"path": "task/issue/number", "text": "8"},
        ])
    );
    assert!(fake
        .seen()
        .iter()
        .all(|r| !r.path.contains("/attachments/")));
    plugin.finish();
}

// --- renew, comments, classify ---

#[test]
fn renew_rewrites_the_marker_in_place() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let before = fake.comments(REPO, 7)[0].clone();
    fake.advance(300);
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": unit["key"], "renewal": 1})),
        json!({"ok": true})
    );
    let after = fake.comments(REPO, 7)[0].clone();
    assert_eq!(after.id, before.id, "edited, not re-posted");
    assert_eq!(after.body, "[afkd-claim] owner=björn-öst[bot] renewal=1");
    assert_eq!(after.created, before.created);
    assert_eq!(
        after.updated,
        before.updated + 300,
        "the liveness stamp moved"
    );
    // A key it does not hold is declined, not guessed at.
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": "acme/widgets#8#1", "renewal": 1})),
        json!({"ok": false})
    );
    plugin.finish();
}

/// `comments` reports what afkd has not been told about, each as afkd's watch reads it:
/// the marker and the bot's own words are left out, a second read carries only what is
/// new, and a forge that cannot be read is `null`, not an empty thread.
#[test]
fn comments_report_what_afkd_has_not_seen() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let read = |plugin: &mut Plugin| plugin.call(json!({"call": "comments", "key": unit["key"]}));

    fake.advance(60);
    let a = fake.comment(
        REPO,
        7,
        "陳大文",
        "看起来不对 🚨\n\n    max_backoff = 30\n",
        0,
    );
    fake.advance(1);
    fake.comment(REPO, 7, ME, "Looking into it.", 0);
    fake.advance(1);
    let b = fake.comment(REPO, 7, "álvaro", "Exponential, please — see §4 🙏", 0);
    let reply = read(&mut plugin);
    assert_eq!(
        reply,
        json!({"comments": [
            {"id": a.to_string(), "author": "陳大文", "author_name": "陳大文",
             "body": "看起来不对 🚨\n\n    max_backoff = 30\n", "at": "2026-09-25T09:59:00Z"},
            {"id": b.to_string(), "author": "álvaro", "author_name": "álvaro",
             "body": "Exponential, please — see §4 🙏", "at": "2026-09-25T09:59:02Z"},
        ]})
    );

    fake.advance(30);
    let c = fake.comment(REPO, 7, "álvaro", "…and cap it at 30s.", 0);
    let reply = read(&mut plugin);
    let ids: Vec<&str> = reply["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [c.to_string()]);

    fake.fail("list comments", 500);
    assert_eq!(read(&mut plugin), json!({"comments": null}));
    fake.heal("list comments");
    assert_eq!(read(&mut plugin), json!({"comments": []}));
    plugin.finish();
}

/// With `discuss_with`, the claim read the thread, so its ids are the unit's `seen` —
/// and never come back as news.
#[test]
fn a_discuss_with_claim_carries_its_thread_as_seen() {
    let fake = forge();
    let asked = fake.comment(REPO, 7, "陳大文", "Can you look at this?", 120);
    let mut settings = settings(&fake);
    settings["discuss_with"] = json!([["陳大文", "álvaro"]]);
    let mut plugin = Plugin::armed(settings);
    let unit = plugin.poll()["unit"].clone();
    assert_eq!(unit["seen"], json!([asked.to_string()]));
    assert_eq!(
        plugin.call(json!({"call": "comments", "key": unit["key"]})),
        json!({"comments": []})
    );
    plugin.finish();
}

#[test]
fn classify_reads_the_park_marker_and_echoes_afkd_otherwise() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let scratch = TempDir::new("classify");
    let classify = |plugin: &mut Plugin, outcome: &str| {
        plugin.call(json!({"call": "classify", "key": "acme/widgets#7#1",
                           "scratch": scratch.path(), "outcome": outcome}))
    };
    assert_eq!(classify(&mut plugin, "clean"), json!({"outcome": "clean"}));
    assert_eq!(
        classify(&mut plugin, "failed"),
        json!({"outcome": "failed"})
    );
    std::fs::write(scratch.path().join("park"), b"").unwrap();
    assert_eq!(classify(&mut plugin, "failed"), json!({"outcome": "park"}));
    assert_eq!(classify(&mut plugin, "clean"), json!({"outcome": "park"}));
    plugin.finish();
}

// --- finish, per outcome ---

/// A clean finish only drops the marker; the issue closes when `on_done`'s calls, which
/// afkd sends after the `finish`, land.
#[test]
fn a_clean_finish_drops_the_marker_and_on_done_closes_after() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.state, "open", "the finish closes nothing");
    assert!(markers(&fake, 7).is_empty());

    for (action, args) in [
        ("remove_label", json!({"label": "afkd/working"})),
        ("close", json!({})),
    ] {
        assert_eq!(
            plugin.act(action, args, &unit),
            json!({"ok": true}),
            "{action}"
        );
    }
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.state, "closed");
    assert!(!issue.labels.contains(&"afkd/working".to_string()));
    plugin.finish();
}

#[test]
fn a_failed_finish_then_on_fail_keeps_a_human_assignee() {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    fake.issue(REPO, 7, TITLE, BODY, &["afkd/ready"], &["alice"]);
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    assert_eq!(fake.issue_state(REPO, 7).assignees, ["alice", ME]);
    let reply = finish(
        &mut plugin,
        &unit,
        "failed",
        facts("fault", Some("cargo test: 3 failed")),
    );
    assert_eq!(reply, json!({"ok": true}));
    for (action, args) in [
        ("remove_label", json!({"label": "afkd/working"})),
        ("unassign", json!({})),
    ] {
        assert_eq!(plugin.act(action, args, &unit), json!({"ok": true}));
    }
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.assignees, ["alice"], "only afkd let go");
    assert_eq!(issue.state, "open");
    assert!(!issue.labels.contains(&"afkd/working".to_string()));
    assert!(markers(&fake, 7).is_empty());
    plugin.finish();
}

/// A park swaps the claim for the awaiting label and lets go of the issue without
/// closing it; `on_park`'s comment, which afkd interpolated before sending, is posted as
/// it came.
#[test]
fn a_park_finish_parks_and_on_park_comments_verbatim() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    let reply = finish(
        &mut plugin,
        &unit,
        "park",
        facts("fault", Some("parked: awaiting a human reply")),
    );
    assert_eq!(reply, json!({"ok": true}));
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.labels.contains(&"afkd/awaiting-reply".to_string()));
    assert!(!issue.labels.contains(&"afkd/claimed".to_string()));
    assert!(issue.assignees.is_empty());
    assert_eq!(issue.state, "open");
    let parked = "Parked after 2m 48s — log: .afkd/runs/260925-095800-unit-7-1/run.log\n\n\
                  看起来 the token expiry needs a human call 🙏";
    assert_eq!(
        plugin.act("comment", json!({"text": parked}), &unit),
        json!({"ok": true})
    );
    let said: Vec<String> = fake.comments(REPO, 7).into_iter().map(|c| c.body).collect();
    assert_eq!(said, [parked]);

    // A human answers, and the parked issue re-arms with the answer in its brief.
    fake.advance(600);
    fake.comment(
        REPO,
        7,
        "陳大文",
        "Use exponential backoff, capped at 30s.",
        0,
    );
    let unit = plugin.poll()["unit"].clone();
    let brief = unit["files"][0]["text"].as_str().unwrap();
    assert!(
        brief.ends_with(
            "\n\n## New comments\n\n**陳大文:** Use exponential backoff, capped at 30s.\n"
        ),
        "{brief}"
    );
    assert!(!fake
        .issue_state(REPO, 7)
        .labels
        .contains(&"afkd/awaiting-reply".to_string()));
    plugin.finish();
}

/// A park that does not land — the forge refuses the awaiting label, which no retry
/// changes — still answers `ok`, since afkd would crash the service otherwise. The claim is released at once so
/// the next poll retries the issue; the second time the same issue fails that way, it is
/// left claimed for a human.
#[test]
fn an_undelivered_park_releases_once_then_leaves_it() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let park = |plugin: &mut Plugin| {
        let unit = plugin.poll()["unit"].clone();
        fake.fail("add label", 422);
        let reply = finish(plugin, &unit, "park", facts("proceed", None));
        fake.heal("add label");
        assert_eq!(reply, json!({"ok": true}));
        unit
    };

    let unit = park(&mut plugin);
    assert!(!fake
        .issue_state(REPO, 7)
        .labels
        .contains(&"afkd/claimed".to_string()));
    let key = unit["key"].as_str().unwrap();
    let stderr = plugin.stderr_soon("releasing the claim");
    assert!(
        stderr.contains(&format!(
            "afkd-gitea: could not deliver the park for {key}; releasing the claim so the \
             next poll retries it"
        )),
        "{stderr}"
    );

    park(&mut plugin);
    assert!(fake
        .issue_state(REPO, 7)
        .labels
        .contains(&"afkd/claimed".to_string()));
    let stderr = plugin.stderr_soon("failed twice");
    assert!(
        stderr.contains(
            "the park for acme/widgets#7 failed twice; leaving the claim in place for a human"
        ),
        "{stderr}"
    );
    assert_eq!(plugin.poll(), json!({"fire": false}));
    plugin.finish();
}

/// On the `discuss_with` path a turn that said nothing ends with exactly one backstop,
/// so afkd is the last speaker and the issue does not re-fire.
#[test]
fn a_silent_discuss_turn_posts_one_backstop() {
    let fake = forge();
    fake.comment(REPO, 7, "álvaro", "Exponential, please — see §4 🙏", 120);
    let mut settings = settings(&fake);
    settings["discuss_with"] = json!(["anyone"]);
    let mut plugin = Plugin::armed(settings);
    let unit = plugin.poll()["unit"].clone();
    finish(&mut plugin, &unit, "clean", facts("proceed", None));
    let mine: Vec<String> = fake
        .comments(REPO, 7)
        .into_iter()
        .filter(|c| c.author == ME)
        .map(|c| c.body)
        .collect();
    assert_eq!(mine, ["reviewed, nothing to add"]);
    // Handed back by a human, the issue stays quiet: afkd spoke last.
    fake.unlabel(REPO, 7, "afkd/claimed");
    assert_eq!(plugin.poll(), json!({"fire": false}));
    plugin.finish();
}

// --- release ---

/// The three shapes a claim-journal key comes in: one the built-in wrote releases the
/// label and deletes its marker; the pre-marker two-part shape names nothing (`null`, so
/// afkd forgets it); a location that is no repo is kept to retry (`false`).
#[test]
fn release_reads_the_three_key_shapes() {
    let fake = forge();
    fake.issue(
        REPO,
        9,
        "Crashed mid-run",
        "",
        &["afkd/ready", "afkd/claimed"],
        &[ME],
    );
    fake.comment_with_id(
        6744,
        REPO,
        9,
        ME,
        "[afkd-claim] owner=björn-öst[bot] renewal=4",
        900,
    );
    let mut plugin = Plugin::armed(settings(&fake));
    assert_eq!(
        plugin.call(json!({"call": "release", "key": "acme/widgets#9#6744"})),
        json!({"released": true})
    );
    let issue = fake.issue_state(REPO, 9);
    assert!(!issue.labels.contains(&"afkd/claimed".to_string()));
    assert_eq!(issue.assignees, [ME], "a release never touches assignees");
    assert!(markers(&fake, 9).is_empty());
    assert_eq!(
        plugin.call(json!({"call": "release", "key": "acme/widgets#9"})),
        json!({"released": null})
    );
    assert_eq!(
        plugin.call(json!({"call": "release", "key": "no-slash#9#1"})),
        json!({"released": false})
    );
    plugin.finish();
}

/// A unit afkd hands straight back — it was stopping when the poll landed — is released
/// and forgotten: a later call about it is declined.
#[test]
fn a_released_unit_is_forgotten() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    assert_eq!(
        plugin.call(json!({"call": "release", "key": unit["key"]})),
        json!({"released": true})
    );
    assert!(markers(&fake, 7).is_empty());
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": unit["key"], "renewal": 1})),
        json!({"ok": false})
    );
    plugin.finish();
}

// --- the line budget ---

/// A 100 KiB issue body cannot cross in one 64 KiB line: the brief is cut, the line fits
/// and decodes, and the brief says where the rest is.
#[test]
fn an_oversized_brief_is_cut_to_fit_one_line() {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    let body = "看起来不对 🚨 — the retry path.\n".repeat(2_600);
    assert!(body.len() > 100 * 1024);
    fake.issue(REPO, 7, TITLE, &body, &["afkd/ready"], &[]);
    let mut plugin = Plugin::armed(settings(&fake));
    let line = plugin.call_raw(json!({"call": "poll"}));
    assert!(line.len() <= MAX_LINE, "{}", line.len());
    let reply: Value = serde_json::from_str(&line).unwrap();
    let brief = reply["unit"]["files"][0]["text"].as_str().unwrap();
    assert!(
        brief.starts_with(&format!("{TITLE}\n\n看起来不对 🚨")),
        "{}",
        &brief[..80]
    );
    assert!(
        brief.ends_with("to fit afkd's 64 KiB plugin line; the rest is not in the task folder]"),
        "{}",
        &brief[brief.len() - 200..]
    );
    plugin.finish();
}

/// With a directory to keep it in, a 100 KiB body and a newest comment after it are handed
/// over whole: the line fits, `task/README.md` is a `from` file, and that file holds the
/// title and body first and the comment, under "New comments", last. Gitea's brief carries
/// comments on a `discuss_with` claim.
#[test]
fn an_oversized_brief_is_handed_over_whole_as_a_file() {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    let body = "看起来不对 🚨 — the retry path.\n".repeat(2_600);
    assert!(body.len() > 100 * 1024);
    fake.issue(REPO, 7, TITLE, &body, &["afkd/ready"], &[]);
    let answer = "Use the key in `.env` — 「bokningar-s3」 🔑";
    fake.comment(REPO, 7, "álvaro", answer, 30);
    let state = TempDir::new("whole-brief");
    let mut settings = settings(&fake);
    settings["discuss_with"] = json!(["anyone"]);
    let mut plugin = Plugin::armed_in(settings, state.path());
    let line = plugin.call_raw(json!({"call": "poll"}));
    assert!(line.len() <= MAX_LINE, "{}", line.len());
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["fire"], true, "{}", plugin.stderr());
    let unit = reply["unit"].clone();
    assert_eq!(unit["files"][0]["path"], "task/README.md");
    assert_eq!(
        unit["files"][0].as_object().unwrap().len(),
        2,
        "path and from"
    );
    let from = std::path::Path::new(unit["files"][0]["from"].as_str().unwrap());
    assert!(
        from.is_absolute() && from.starts_with(state.path()),
        "{from:?}"
    );
    let whole = std::fs::read_to_string(from).unwrap();
    assert!(
        whole.starts_with(&format!("{TITLE}\n\n{body}")),
        "{}",
        &whole[..80]
    );
    assert!(
        whole.ends_with(&format!("## New comments\n\n**álvaro:** {answer}\n")),
        "{}",
        &whole[whole.len() - 120..]
    );
    assert!(!whole.contains("[afkd-gitea:"), "nothing is cut");
    let stderr = plugin.stderr_soon("handed over whole");
    assert!(
        stderr.contains(
            "the brief for acme/widgets#7 is over afkd's 64 KiB plugin line and is handed over \
             whole as task/README.md"
        ),
        "{stderr}"
    );
    finish(&mut plugin, &unit, "clean", facts("proceed", None));
    assert!(!from.exists(), "finish deletes the file");
    plugin.finish();
}

/// 400 comments of 300 bytes are over the line too: the reply keeps the newest that fit.
#[test]
fn an_overflowing_thread_is_cut_to_fit_one_line() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let mut last = 0;
    for _ in 0..400 {
        fake.advance(1);
        last = fake.comment(REPO, 7, "álvaro", &"x".repeat(300), 0);
    }
    let line = plugin.call_raw(json!({"call": "comments", "key": unit["key"]}));
    assert!(line.len() <= MAX_LINE, "{}", line.len());
    let reply: Value = serde_json::from_str(&line).unwrap();
    let kept = reply["comments"].as_array().unwrap();
    assert!(kept.len() > 100 && kept.len() < 400, "{}", kept.len());
    assert_eq!(
        kept.last().unwrap()["id"],
        last.to_string(),
        "the newest survive"
    );
    let stderr = plugin.stderr_soon("did not fit");
    assert!(
        stderr.contains("did not fit afkd's 64 KiB plugin line"),
        "{stderr}"
    );
    plugin.finish();
}

// --- the hooks' actions over `call` ---

/// Every action a hook can call crosses the real wire as one `call` and lands on the
/// forge, on the claimed issue: through a live unit, then — after `finish` — a post-run
/// call still reaches it, until afkd releases the key and a call is refused by name.
#[test]
fn every_action_over_call_lands_on_the_forge() {
    let fake = forge();
    fake.define_label(REPO, "afkd/reviewed ✅", false);
    fake.issue(REPO, 7, TITLE, BODY, &["afkd/ready"], &["alice"]);
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let key = &unit["key"];
    let markdown = "## 完了 ✅\n\n- took 3m 12s\n- literal: #{run.x}\n\n```\nok\n```";

    assert_eq!(
        plugin.act("assign_me", json!({}), &unit),
        json!({"ok": true})
    );
    assert_eq!(fake.issue_state(REPO, 7).assignees, ["alice", ME]);
    assert_eq!(
        plugin.act("add_label", json!({"label": "afkd/reviewed ✅"}), &unit),
        json!({"ok": true})
    );
    assert_eq!(
        plugin.act("remove_label", json!({"label": "afkd/ready"}), &unit),
        json!({"ok": true})
    );
    assert_eq!(
        fake.issue_state(REPO, 7).labels,
        ["afkd/claimed", "afkd/reviewed ✅"]
    );
    assert_eq!(
        plugin.act("comment", json!({"text": markdown}), &unit),
        json!({"ok": true})
    );
    let said: Vec<(String, String)> = fake
        .comments(REPO, 7)
        .into_iter()
        .filter(|c| !c.body.starts_with("[afkd-claim]"))
        .map(|c| (c.author, c.body))
        .collect();
    assert_eq!(said, [(ME.to_string(), markdown.to_string())]);
    assert_eq!(
        plugin.act("unassign", json!({}), &unit),
        json!({"ok": true})
    );
    assert_eq!(fake.issue_state(REPO, 7).assignees, ["alice"]);

    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    assert_eq!(fake.issue_state(REPO, 7).state, "open");
    assert_eq!(plugin.act("close", json!({}), &unit), json!({"ok": true}));
    assert_eq!(fake.issue_state(REPO, 7).state, "closed");

    assert_eq!(
        plugin.call(json!({"call": "release", "key": key})),
        json!({"released": true})
    );
    let refused = format!(
        "comment for {}, which this plugin holds no claim on",
        key.as_str().unwrap()
    );
    assert_eq!(
        plugin.act("comment", json!({"text": "late"}), &unit),
        json!({"ok": false, "error": refused})
    );
    let stderr = plugin.stderr_soon(&refused);
    assert!(
        stderr.contains(&format!("afkd-gitea: {refused}")),
        "{stderr}"
    );
    plugin.finish();
}

/// A hook's `add_label` for a label the repository never defined — which Gitea drops
/// under a 200 — is refused with the forge's sentence, so afkd fails the hook there.
#[test]
fn an_add_label_gitea_drops_is_refused_over_call() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    assert_eq!(
        plugin.act("add_label", json!({"label": "undefined"}), &unit),
        json!({"ok": false, "error": "gitea add label: label “undefined” was not applied \
                                        (the repository defines no such label)"})
    );
    plugin.finish();
}

// --- pr ---

const PR_KIND: &str = "pr";
const HEAD: &str = "feature/retry-backoff";
/// The PR's title: the quotes a log line wraps it in, wide CJK and an emoji.
const PR_TITLE: &str = "Cap the retry backoff — \"重试\" 上限 🚦";
/// A review comment as a human writes one: wide text, an emoji, a fenced block, and a
/// trailing newline the brief trims.
const ASK: &str =
    "看起来不对 🚨 — the backoff never caps.\n\n```rust\nlet backoff = Duration::ZERO;\n```\n";

/// The bot's own PR #7 mid-review: the bot said it pushed a fix ten minutes ago, then
/// 陳大文 commented and carol reviewed. Returns the fake and carol's review id.
fn pr_forge() -> (FakeGitea, u64) {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    fake.pull(REPO, 7, PR_TITLE, ME, HEAD);
    fake.comment(REPO, 7, ME, "Pushed a fix.", 600);
    fake.comment(REPO, 7, "陳大文", ASK, 300);
    let review = fake.review(REPO, 7, "carol", 200);
    (fake, review)
}

/// A full `pr` block, lowered as afkd lowers it: `author_me` a `bool` as its word, and
/// afkd's own keys along for the ride.
fn pr_settings(fake: &FakeGitea) -> Value {
    json!({
        "base_url": fake.base_url(),
        "repo": REPO,
        "token": TOKEN,
        "author_me": "true",
        "every": "2m",
        "max_attempts": "2",
    })
}

/// The PR kind lists what it answers: no `classify` — the built-in keeps the spine's
/// default, so a PR never parks — and no `attempt_failed`.
#[test]
fn a_pr_hello_arms_and_lists_release_renew_comments() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::spawn();
    assert_eq!(
        plugin.hello(PR_KIND, pr_settings(&fake)),
        json!({"ok": true, "proto": 2, "calls": ["release", "renew", "comments"]})
    );
    assert!(
        fake.seen().iter().all(|r| r.path == "/api/v1/user"),
        "hello reads only the token's user"
    );
    plugin.finish();
}

/// The won race over a PR with new human feedback hands over exactly the unit the
/// built-in would have run: its journal key and session thread, every field the
/// manifest's `Pull_Request` declares, the claim-time comment ids, its identity, the five
/// env names, and the review brief beside `task/pr/number`. The
/// forge then carries the claim's status — only `afkd/claimed` is created, since a PR
/// never parks — and a second poll does not claim the same PR again.
#[test]
fn a_won_pr_race_hands_over_the_built_ins_unit() {
    let (fake, review) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let reply = plugin.poll();
    assert_eq!(reply["fire"], true, "{}", plugin.stderr());
    let thread = fake.comments(REPO, 7);
    let marker = markers(&fake, 7);
    assert_eq!(marker.len(), 1, "one marker, ours");
    assert_eq!(
        reply["unit"],
        json!({
            "id": "7",
            "key": format!("acme/widgets#7#{}", marker[0]),
            "fields": {
                "title": PR_TITLE,
                "url": fake.url(REPO, 7),
                "number": 7,
                "branch": HEAD,
            },
            "thread": "acme/widgets#7",
            "seen": [thread[0].id.to_string(), thread[1].id.to_string()],
            "self": ME,
            "env": {
                "GITEA_BASE_URL": fake.base_url(),
                "GITEA_PR_BRANCH": HEAD,
                "GITEA_PR_NUMBER": "7",
                "GITEA_REPO": REPO,
                "GITEA_TOKEN": TOKEN,
            },
            "files": [
                {"path": "task/README.md", "text": format!(
                    "Address review feedback on PR #7.\n\n## New feedback\n\n**陳大文:** {}\n\n\
                     **carol:** (review {review})\n",
                    ASK.trim_end()
                )},
                {"path": "task/pr/number", "text": "7"},
            ],
        })
    );

    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.labels, ["afkd/claimed"]);
    assert!(issue.assignees.is_empty(), "the claim assigns no one");
    on_claim(&mut plugin, &reply["unit"]);
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.labels, ["afkd/claimed", "afkd/working"]);
    assert_eq!(issue.assignees, [ME]);
    let managed: Vec<(String, bool)> = fake
        .labels(REPO)
        .into_iter()
        .filter(|l| l.name.starts_with("afkd/") && l.name != "afkd/working")
        .map(|l| (l.name, l.exclusive))
        .collect();
    assert_eq!(managed, [("afkd/claimed".into(), false)]);
    // Gitea is asked for the open PRs, and for this PR's reviews.
    let seen = fake.seen();
    let list = seen
        .iter()
        .find(|r| r.path == "/api/v1/repos/acme/widgets/pulls")
        .expect("the pulls were listed");
    assert_eq!(list.query, [("state".to_string(), "open".to_string())]);
    assert!(seen
        .iter()
        .any(|r| r.method == "GET" && r.path == "/api/v1/repos/acme/widgets/pulls/7/reviews"));
    // The feedback is still unanswered, so the PR is a candidate again — but the live
    // marker out-orders the re-claim, which takes its own marker back.
    assert_eq!(plugin.poll(), json!({"fire": false}));
    assert_eq!(markers(&fake, 7), marker, "only the first marker remains");
    plugin.finish();
}

/// A live rival marker posted a minute earlier out-orders ours: nothing is handed over,
/// our marker is taken back, and no status is written.
#[test]
fn a_lost_pr_race_hands_over_nothing() {
    let (fake, _) = pr_forge();
    fake.comment_with_id(
        424_242,
        REPO,
        7,
        "autocoder",
        "[afkd-claim] owner=autocoder",
        60,
    );
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    assert_eq!(plugin.poll(), json!({"fire": false}));
    assert_eq!(
        markers(&fake, 7),
        [424_242],
        "only the rival's marker is left"
    );
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.labels.is_empty(), "{:?}", issue.labels);
    assert!(issue.assignees.is_empty());
    plugin.finish();
}

/// A PR whose feedback the bot already answered does not fire — a review older than its
/// reply, and a rival's claim marker newer than it, included: a marker is not feedback.
/// The idle scan writes nothing and creates no label.
#[test]
fn a_pr_with_no_new_feedback_does_not_fire() {
    let fake = FakeGitea::start(ME);
    fake.pull(REPO, 7, PR_TITLE, ME, HEAD);
    fake.comment(REPO, 7, "陳大文", ASK, 300);
    fake.review(REPO, 7, "carol", 200);
    fake.comment(REPO, 7, ME, "Capped at 30s — see the new commit.", 100);
    fake.comment(REPO, 7, "autocoder", "[afkd-claim] owner=autocoder", 50);
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    assert_eq!(plugin.poll(), json!({"fire": false}));
    assert!(
        fake.seen().iter().all(|r| r.method == "GET"),
        "an idle scan writes nothing: {:?}",
        fake.seen()
    );
    assert!(fake.labels(REPO).is_empty());
    plugin.finish();
}

/// `author_me` passes over a PR someone else opened without reading its thread; without
/// the flag the same PR is anyone's to review.
#[test]
fn author_me_passes_over_someone_elses_pr() {
    let fake = FakeGitea::start(ME);
    fake.define_label(REPO, "afkd/working", false);
    fake.pull(REPO, 8, "Add jitter", "alice", "alice/jitter");
    fake.comment(REPO, 8, "陳大文", ASK, 300);
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    assert_eq!(plugin.poll(), json!({"fire": false}));
    let seen = fake.seen();
    assert!(seen.iter().all(|r| r.method == "GET"), "{seen:?}");
    assert!(
        !seen.iter().any(|r| r.path.contains("/8/")),
        "the filter precedes the thread reads: {seen:?}"
    );
    plugin.finish();

    let mut settings = pr_settings(&fake);
    settings.as_object_mut().unwrap().remove("author_me");
    let mut plugin = Plugin::armed_as(PR_KIND, settings);
    let unit = plugin.poll()["unit"].clone();
    assert_eq!(unit["thread"], "acme/widgets#8");
    assert_eq!(unit["env"]["GITEA_PR_BRANCH"], "alice/jitter");
    plugin.finish();
}

#[test]
fn a_pr_claim_renews_in_place() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let marker = markers(&fake, 7)[0];
    let before = fake
        .comments(REPO, 7)
        .into_iter()
        .find(|c| c.id == marker)
        .unwrap();
    fake.advance(300);
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": unit["key"], "renewal": 1})),
        json!({"ok": true})
    );
    let after = fake
        .comments(REPO, 7)
        .into_iter()
        .find(|c| c.id == marker)
        .expect("edited, not re-posted");
    assert_eq!(after.body, "[afkd-claim] owner=björn-öst[bot] renewal=1");
    assert_eq!(after.created, before.created);
    assert_eq!(
        after.updated,
        before.updated + 300,
        "the liveness stamp moved"
    );
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": "acme/widgets#8#1", "renewal": 1})),
        json!({"ok": false})
    );
    plugin.finish();
}

/// `comments` over a PR reports what humans said after the claim, as afkd's watch reads
/// it: the claim-time thread the brief was built from is `seen` and never re-sent, the
/// bot's own words and its marker are left out, a second read carries only what is new,
/// and a forge that cannot be read is `null`.
#[test]
fn pr_comments_report_only_what_afkd_has_not_seen() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    let read = |plugin: &mut Plugin| plugin.call(json!({"call": "comments", "key": unit["key"]}));

    fake.advance(60);
    let a = fake.comment(REPO, 7, "álvaro", "Also the jitter?\n\n- ±10%\n- ±20%", 0);
    fake.advance(1);
    fake.comment(REPO, 7, ME, "On it.", 0);
    fake.advance(1);
    let b = fake.comment(REPO, 7, "陳大文", "👍 cap looks right", 0);
    assert_eq!(
        read(&mut plugin),
        json!({"comments": [
            {"id": a.to_string(), "author": "álvaro", "author_name": "álvaro",
             "body": "Also the jitter?\n\n- ±10%\n- ±20%", "at": "2026-09-25T09:59:00Z"},
            {"id": b.to_string(), "author": "陳大文", "author_name": "陳大文",
             "body": "👍 cap looks right", "at": "2026-09-25T09:59:02Z"},
        ]})
    );

    fake.advance(30);
    let c = fake.comment(REPO, 7, "carol", "LGTM once CI is green.", 0);
    let reply = read(&mut plugin);
    let ids: Vec<&str> = reply["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [c.to_string()]);

    fake.fail("list comments", 500);
    assert_eq!(read(&mut plugin), json!({"comments": null}));
    plugin.finish();
}

/// `release` drops a live PR claim — the status label and the marker, never an assignee
/// — and forgets the unit; and a journal key a crashed plugin left behind releases the
/// same way from a fresh one.
#[test]
fn a_pr_release_drops_the_claim() {
    let (fake, _) = pr_forge();
    // An earlier plugin claimed #7 and died mid-run, leaving its journal key.
    let mut crashed = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = crashed.poll()["unit"].clone();
    on_claim(&mut crashed, &unit);
    let stale = unit["key"].clone();
    drop(crashed);
    assert_eq!(
        fake.issue_state(REPO, 7).labels,
        ["afkd/claimed", "afkd/working"]
    );

    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    assert_eq!(
        plugin.call(json!({"call": "release", "key": stale})),
        json!({"released": true})
    );
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.labels, ["afkd/working"]);
    assert_eq!(issue.assignees, [ME], "a release never touches assignees");
    assert!(markers(&fake, 7).is_empty());

    // With the stale marker gone, the unanswered feedback is claimed afresh — and a
    // live unit handed straight back is released and forgotten.
    let unit = plugin.poll()["unit"].clone();
    assert_ne!(unit["key"], stale);
    assert_eq!(
        plugin.call(json!({"call": "release", "key": unit["key"]})),
        json!({"released": true})
    );
    assert!(!fake
        .issue_state(REPO, 7)
        .labels
        .contains(&"afkd/claimed".to_string()));
    assert!(markers(&fake, 7).is_empty());
    assert_eq!(
        plugin.call(json!({"call": "renew", "key": unit["key"], "renewal": 1})),
        json!({"ok": false})
    );
    plugin.finish();
}

/// A clean round, then `on_done`'s call, leaves the PR open — a human's merge ends the
/// loop, not afkd — and the marker off. The status label stays, since it is not the gate:
/// the loop is the watermark's. Once the bot has answered, the PR is quiet; the next
/// human word fires it again, with only that word in the brief.
#[test]
fn a_clean_pr_finish_then_on_done_leaves_the_pr_open() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    assert_eq!(
        plugin.act("pr_remove_label", json!({"label": "afkd/working"}), &unit),
        json!({"ok": true})
    );
    let issue = fake.issue_state(REPO, 7);
    assert_eq!(issue.state, "open");
    assert_eq!(issue.labels, ["afkd/claimed"]);
    assert_eq!(issue.assignees, [ME], "`on_done` keeps the bot on its PR");
    assert!(markers(&fake, 7).is_empty());

    // The agent answered through the skill during the run.
    fake.advance(60);
    fake.comment(REPO, 7, ME, "Capped at 30s; see 4f2a9c1.", 0);
    assert_eq!(plugin.poll(), json!({"fire": false}));

    fake.advance(60);
    fake.comment(
        REPO,
        7,
        "álvaro",
        "Thanks — one nit: name it `MAX_BACKOFF`.",
        0,
    );
    let unit = plugin.poll()["unit"].clone();
    assert_eq!(
        unit["files"][0]["text"],
        "Address review feedback on PR #7.\n\n## New feedback\n\n\
         **álvaro:** Thanks — one nit: name it `MAX_BACKOFF`.\n"
    );
    plugin.finish();
}

/// A failed round, then `on_fail`'s calls: the bot lets go and drops its working label,
/// the PR stays open, and the marker comes off.
#[test]
fn a_failed_pr_finish_then_on_fail_lets_go() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    assert_eq!(fake.issue_state(REPO, 7).assignees, [ME]);
    let reply = finish(
        &mut plugin,
        &unit,
        "failed",
        facts("fault", Some("cargo test: 3 failed")),
    );
    assert_eq!(reply, json!({"ok": true}));
    for (action, args) in [
        ("pr_remove_label", json!({"label": "afkd/working"})),
        ("pr_unassign", json!({})),
    ] {
        assert_eq!(plugin.act(action, args, &unit), json!({"ok": true}));
    }
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.assignees.is_empty());
    assert_eq!(issue.labels, ["afkd/claimed"]);
    assert_eq!(issue.state, "open");
    assert!(markers(&fake, 7).is_empty());
    plugin.finish();
}

/// `classify` is not a call the PR kind lists, so it is refused like any unlisted call
/// — even with a park marker in the scratch directory.
#[test]
fn a_pr_service_refuses_classify() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let scratch = TempDir::new("pr-classify");
    std::fs::write(scratch.path().join("park"), b"").unwrap();
    assert_eq!(
        plugin.call(json!({"call": "classify", "key": "acme/widgets#7#1",
                           "scratch": scratch.path(), "outcome": "failed"})),
        json!({"ok": false})
    );
    let stderr = plugin.stderr_soon("did not list");
    assert!(
        stderr
            .contains("afkd-gitea: afkd sent a call this plugin did not list in its `hello` reply"),
        "{stderr}"
    );
    plugin.finish();
}

// --- a call names its item ---

/// A call acts on the item its handle names, never on a claim it implies: with issue #7
/// finished and #8 claimed and live, #7's `on_done` — sent after `finish`, as afkd sends
/// it — comments on and closes the finished issue over the real wire and leaves the live
/// one open and silent. On a pull request service the same holds under its own names: a
/// `pr_comment` after `finish` lands on the pull request its handle names.
#[test]
fn a_post_run_call_acts_on_the_finished_item_its_handle_names() {
    let fake = forge();
    fake.issue(
        REPO,
        8,
        "第二の課題 — the next one 🚧",
        "And this.",
        &["afkd/ready"],
        &[],
    );
    let mut plugin = Plugin::armed(settings(&fake));
    let first = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &first);
    assert_eq!(
        finish(&mut plugin, &first, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    let second = plugin.poll()["unit"].clone();
    assert_eq!(second["id"], "8", "{second}");

    let landed = "afkd landed this issue in 2m48s.\n\n— 完了 ✅";
    for (action, args) in [("comment", json!({"text": landed})), ("close", json!({}))] {
        assert_eq!(
            plugin.act(action, args, &first),
            json!({"ok": true}),
            "{action}"
        );
    }
    let said = |n: u64| -> Vec<String> {
        fake.comments(REPO, n)
            .into_iter()
            .filter(|c| c.body == landed)
            .map(|c| c.body)
            .collect()
    };
    assert_eq!(said(7), [landed]);
    assert_eq!(fake.issue_state(REPO, 7).state, "closed");
    assert!(said(8).is_empty(), "the live issue got nothing");
    assert_eq!(fake.issue_state(REPO, 8).state, "open");
    plugin.finish();

    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    let round = "Round done ✅ — see 4f2a9c1.";
    assert_eq!(
        plugin.act("pr_comment", json!({"text": round}), &unit),
        json!({"ok": true})
    );
    assert!(fake
        .comments(REPO, 7)
        .iter()
        .any(|c| c.author == ME && c.body == round));
    plugin.finish();
}

// --- Gitea out of reach: the outbox ---

/// A label an `on_fail` adds: slashed, with an emoji.
const NEEDS_HUMAN: &str = "needs/human 🚧";

/// What an `on_fail` comments: wide CJK, an em dash, and a fenced block on later lines.
const FAILED_NOTE: &str = "attempts spent — 修复 failed twice\n\n```\nexit 128\n```";

/// The issue as a log line names it.
fn issue_named() -> String {
    format!("issue \"{TITLE}\" (acme/widgets#7)")
}

/// Whether `stderr` has the line for a write queued because its first try reached no
/// forge: the stage, then whatever the transport said, then what was queued.
fn queued(stderr: &str, item: &str, stage: &str, what: &str) -> bool {
    let (head, tail) = (
        format!("afkd-gitea: gitea is unreachable for {item}: gitea {stage}: no response ("),
        format!("; {what} is queued and retried for up to 1h"),
    );
    stderr
        .lines()
        .any(|line| line.starts_with(&head) && line.ends_with(&tail))
}

/// Each call of an `on_fail` slot during an outage answers `ok` at once, so the slot runs
/// on; the first is queued with what went wrong and the rest behind it, one line each.
/// Once Gitea is back the worker lands all three, in the order they were called, and says
/// so.
#[test]
fn a_call_during_an_outage_answers_ok_and_lands_when_gitea_returns() {
    let fake = forge();
    fake.define_label(REPO, NEEDS_HUMAN, false);
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);

    fake.outage();
    for (action, args) in [
        ("add_label", json!({"label": NEEDS_HUMAN})),
        ("comment", json!({"text": FAILED_NOTE})),
        ("unassign", json!({})),
    ] {
        assert_eq!(
            plugin.act(action, args, &unit),
            json!({"ok": true}),
            "{action}: {}",
            plugin.stderr()
        );
    }
    let item = issue_named();
    let stderr = plugin.stderr_soon("unassigning the bot is queued behind them");
    assert!(
        queued(
            &stderr,
            &item,
            "add label",
            &format!("adding the label \"{NEEDS_HUMAN}\"")
        ),
        "{stderr}"
    );
    for what in [
        "the comment \"attempts spent — 修复 failed twice…\"".to_string(),
        "unassigning the bot".to_string(),
    ] {
        let line = format!(
            "afkd-gitea: gitea still owes {item} earlier writes; {what} is queued behind them"
        );
        assert!(stderr.contains(&line), "{line}\n{stderr}");
    }
    assert!(!fake.dropped().is_empty(), "the first write did go out");
    assert_eq!(fake.issue_state(REPO, 7).assignees, [ME], "nothing landed");

    let restored = fake.seen().len();
    fake.restore();
    soon("the backlog landed", &plugin, || {
        plugin.stderr().contains("unassigning the bot landed after")
    });
    assert_eq!(
        writes_since(&fake, restored),
        [
            "POST /api/v1/repos/acme/widgets/issues/7/labels",
            "POST /api/v1/repos/acme/widgets/issues/7/comments",
            "PATCH /api/v1/repos/acme/widgets/issues/7",
        ]
    );
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.labels.contains(&NEEDS_HUMAN.to_string()));
    assert!(issue.assignees.is_empty());
    let said: Vec<String> = fake.comments(REPO, 7).into_iter().map(|c| c.body).collect();
    assert!(said.contains(&FAILED_NOTE.to_string()), "{said:?}");
    let stderr = plugin.finish();
    assert!(
        stderr.contains(&format!(
            "afkd-gitea: gitea is back for {item}: adding the label \"{NEEDS_HUMAN}\" landed \
             after "
        )),
        "{stderr}"
    );
}

/// The run-end report through an outage: the claim marker's delete is queued at
/// `finish`, and the `on_fail` slot's calls after it queue behind it, so once Gitea is
/// back the marker goes first and the slot's writes follow in order.
#[test]
fn a_finish_during_an_outage_releases_the_marker_before_the_post_run_slot() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    let marker = markers(&fake, 7)[0];

    fake.outage();
    let reply = finish(
        &mut plugin,
        &unit,
        "failed",
        facts("fault", Some("cargo test: 3 failed")),
    );
    assert_eq!(reply, json!({"ok": true}));
    for (action, args) in [
        ("remove_label", json!({"label": "afkd/working"})),
        ("unassign", json!({})),
    ] {
        assert_eq!(plugin.act(action, args, &unit), json!({"ok": true}));
    }
    let stderr = plugin.stderr_soon("unassigning the bot is queued behind them");
    assert!(
        queued(
            &stderr,
            &issue_named(),
            "delete comment",
            "deleting the claim marker"
        ),
        "{stderr}"
    );

    let restored = fake.seen().len();
    fake.restore();
    soon("the on_fail state", &plugin, || {
        plugin.stderr().contains("unassigning the bot landed after")
    });
    let working = fake
        .labels(REPO)
        .into_iter()
        .find(|l| l.name == "afkd/working")
        .expect("defined")
        .id;
    assert_eq!(
        writes_since(&fake, restored),
        [
            format!("DELETE /api/v1/repos/acme/widgets/issues/comments/{marker}"),
            format!("DELETE /api/v1/repos/acme/widgets/issues/7/labels/{working}"),
            "PATCH /api/v1/repos/acme/widgets/issues/7".to_string(),
        ]
    );
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.assignees.is_empty());
    assert!(!issue.labels.contains(&"afkd/working".to_string()));
    assert!(markers(&fake, 7).is_empty());
    plugin.finish();
}

/// A 429 or a 5xx is the forge saying "not now": queued, `ok`, and landed once the forge
/// takes it. Any other 4xx is its answer about the write, which no retry changes: the
/// call's sentence, and nothing queued.
#[test]
fn a_429_or_5xx_is_queued_and_another_4xx_answers_its_sentence() {
    let fake = forge();
    fake.define_label(REPO, NEEDS_HUMAN, false);
    fake.define_label(REPO, "afkd/reviewed ✅", false);
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();

    for status in [429, 503] {
        let label = if status == 429 {
            NEEDS_HUMAN
        } else {
            "afkd/working"
        };
        fake.fail("add label", status);
        assert_eq!(
            plugin.act("add_label", json!({"label": label}), &unit),
            json!({"ok": true}),
            "{status}"
        );
        let line = format!(
            "afkd-gitea: gitea is unreachable for {}: gitea add label: forge returned status \
             {status}; adding the label \"{label}\" is queued and retried for up to 1h",
            issue_named()
        );
        let stderr = plugin.stderr_soon(&line);
        assert!(stderr.contains(&line), "{stderr}");
        fake.heal("add label");
        let landed = format!("adding the label \"{label}\" landed after");
        soon("the label landed", &plugin, || {
            plugin.stderr().contains(&landed)
        });
        assert!(fake
            .issue_state(REPO, 7)
            .labels
            .contains(&label.to_string()));
    }

    fake.fail("add label", 403);
    assert_eq!(
        plugin.act("add_label", json!({"label": "afkd/reviewed ✅"}), &unit),
        json!({"ok": false, "error": "gitea add label: forge returned status 403"})
    );
    fake.heal("add label");
    let stderr = plugin.finish();
    assert!(
        !stderr.contains("still owed"),
        "nothing was queued: {stderr}"
    );
}

/// A write queued through an outage that the forge, once back, refuses is given up at
/// once with one loud line naming the issue and what is lost — and the item's next write
/// still lands.
#[test]
fn a_queued_write_the_forge_then_refuses_is_given_up_loudly() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();

    fake.outage();
    for (action, args) in [
        ("add_label", json!({"label": NEEDS_HUMAN})),
        ("comment", json!({"text": FAILED_NOTE})),
    ] {
        assert_eq!(plugin.act(action, args, &unit), json!({"ok": true}));
    }
    fake.fail("add label", 422);
    fake.restore();
    let lost = format!(
        "afkd-gitea: gave up on {} after 5s: adding the label \"{NEEDS_HUMAN}\" is lost — \
         gitea add label: forge returned status 422",
        issue_named()
    );
    soon("the refused label given up", &plugin, || {
        plugin.stderr().contains(&lost)
    });
    soon("the comment behind it landed", &plugin, || {
        fake.comments(REPO, 7).iter().any(|c| c.body == FAILED_NOTE)
    });
    fake.heal("add label");
    plugin.finish();
}

/// A park Gitea cannot be reached for is queued, not refused: `finish` takes no
/// fallback, so the claim stays on rather than being released under a park that still
/// lands; once Gitea is back the issue is parked and its marker gone.
#[test]
fn a_park_during_an_outage_is_queued_then_lands() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);

    fake.outage();
    let reply = finish(
        &mut plugin,
        &unit,
        "park",
        facts("fault", Some("parked: awaiting a human reply")),
    );
    assert_eq!(reply, json!({"ok": true}));
    let stderr = plugin.stderr_soon("deleting the claim marker is queued behind them");
    assert!(
        queued(&stderr, &issue_named(), "add label", "parking it"),
        "{stderr}"
    );
    assert!(!stderr.contains("could not deliver"), "{stderr}");
    assert!(fake
        .issue_state(REPO, 7)
        .labels
        .contains(&"afkd/claimed".to_string()));

    fake.restore();
    soon("the park landed", &plugin, || {
        plugin
            .stderr()
            .contains("deleting the claim marker landed after")
    });
    let issue = fake.issue_state(REPO, 7);
    assert!(issue.labels.contains(&"afkd/awaiting-reply".to_string()));
    assert!(!issue.labels.contains(&"afkd/claimed".to_string()));
    assert!(issue.assignees.is_empty());
    assert!(markers(&fake, 7).is_empty());
    plugin.finish();
}

/// The PR kind's round end through an outage: the marker's delete and the `on_done`'s
/// calls are queued under the PR's own name, and land in order once Gitea is back.
#[test]
fn a_pr_round_end_during_an_outage_lands_when_gitea_returns() {
    let (fake, _) = pr_forge();
    let mut plugin = Plugin::armed_as(PR_KIND, pr_settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    let marker = markers(&fake, 7)[0];

    fake.outage();
    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    let done = "Round done ✅ — 重试 now caps at 30s.\n\nSee the run log.";
    for (action, args) in [
        ("pr_comment", json!({"text": done})),
        ("pr_unassign", json!({})),
    ] {
        assert_eq!(plugin.act(action, args, &unit), json!({"ok": true}));
    }
    let pr = format!("pull request \"{PR_TITLE}\" (acme/widgets#7)");
    let stderr = plugin.stderr_soon("unassigning the bot is queued behind them");
    assert!(
        queued(&stderr, &pr, "delete comment", "deleting the claim marker"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "afkd-gitea: gitea still owes {pr} earlier writes; the comment \"Round done ✅ — \
             重试 now caps at 30s.…\" is queued behind them"
        )),
        "{stderr}"
    );

    let restored = fake.seen().len();
    fake.restore();
    soon("the round end landed", &plugin, || {
        plugin.stderr().contains("unassigning the bot landed after")
    });
    assert_eq!(
        writes_since(&fake, restored),
        [
            format!("DELETE /api/v1/repos/acme/widgets/issues/comments/{marker}"),
            "POST /api/v1/repos/acme/widgets/issues/7/comments".to_string(),
            "PATCH /api/v1/repos/acme/widgets/issues/7".to_string(),
        ]
    );
    assert!(markers(&fake, 7).is_empty());
    assert!(fake.issue_state(REPO, 7).assignees.is_empty());
    plugin.finish();
}

/// afkd closing stdin while writes are still owed: the plugin exits cleanly, naming each
/// on its way out.
#[test]
fn closing_stdin_with_writes_owed_names_them() {
    let fake = forge();
    let mut plugin = Plugin::armed(settings(&fake));
    let unit = plugin.poll()["unit"].clone();
    on_claim(&mut plugin, &unit);
    fake.outage();
    assert_eq!(
        finish(&mut plugin, &unit, "clean", facts("proceed", None)),
        json!({"ok": true})
    );
    assert_eq!(plugin.act("close", json!({}), &unit), json!({"ok": true}));
    let stderr = plugin.finish();
    let item = issue_named();
    for what in ["deleting the claim marker", "closing it"] {
        let line = format!("afkd-gitea: afkd ended the plugin with {what} for {item} still owed");
        assert!(stderr.contains(&line), "{line}\n{stderr}");
    }
}
