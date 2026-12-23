//! A whole claim and each action, driven over the wire against the built binary. Every leg
//! holds the fake without a fault.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use common::fake::{Failure, FakeJira, ADA, BASE_URL, EMAIL, TOKEN};
use common::{comments, handle, once, settings, Plugin, TempDir};
use serde_json::{json, Value};

const OURS: &str = "[afkd-claim] owner=afkd-4242";

fn clean(jira: &FakeJira) {
    assert_eq!(jira.faults(), Vec::<String>::new());
}

/// A site with one issue waiting, `OPS-1`, and a plugin that has claimed it.
fn claimed() -> (FakeJira, Plugin, Value) {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    let mut plugin = Plugin::armed(settings(&jira.url()));
    let unit = plugin.claim();
    (jira, plugin, unit)
}

fn keyed(call: &str, unit: &Value) -> Value {
    json!({ "call": call, "key": unit["key"] })
}

#[test]
fn a_claim_is_briefed_renewed_watched_and_finished() {
    let jira = FakeJira::start();
    let id = jira.seed_issue("OPS-1", "To Do", "Fix the pump");
    jira.seed_issue("OPS-2", "In Progress", "Overhaul the boiler room");
    jira.edit("OPS-1", |issue| {
        issue.description = common::fake::adf("It leaks.");
        issue.labels = vec!["plumbing".into()];
        issue.assignee = Some(ADA.into());
        issue.parent = Some("OPS-2".into());
        issue.attachments = vec![("trace.log".into(), b"x".to_vec())];
    });
    jira.seed_comment("OPS-1", ADA, "Since Tuesday.", Duration::from_secs(60));
    let mut plugin = Plugin::spawn();
    assert_eq!(
        plugin.hello(settings(&jira.url())),
        json!({ "ok": true, "proto": 2, "calls": ["release", "renew", "comments"] })
    );

    let unit = plugin.claim();
    assert_eq!(unit["id"], "OPS-1");
    assert_eq!(unit["thread"], id);
    assert_eq!(unit["self"], "712020:afkd");
    assert_eq!(
        unit["fields"],
        json!({
            "project": "OPS", "title": "Fix the pump",
            "url": format!("{BASE_URL}/browse/OPS-1"), "description": "It leaks.",
            "status": "To Do", "type": "Task", "labels": ["plumbing"],
            "priority": "Medium", "assignee": "Ada Lovelace", "parent": "OPS-2",
        })
    );
    assert_eq!(unit["args"], json!({ "site": jira.site() }));
    assert_eq!(unit["files"][0]["path"], "task/README.md");
    let brief = unit["files"][0]["text"].as_str().unwrap();
    for part in [
        "Fix the pump",
        "It leaks.",
        "trace.log",
        "**Ada Lovelace:** Since Tuesday.",
    ] {
        assert!(brief.contains(part), "{part} is not in {brief}");
    }
    assert!(!brief.contains("[afkd-claim]"), "{brief}");

    assert_eq!(
        plugin.call(json!({ "call": "renew", "key": unit["key"], "renewal": 1 })),
        json!({ "ok": true })
    );
    assert_eq!(
        comments(&jira, "OPS-1"),
        ["Since Tuesday.".to_string(), format!("{OURS} renewal=1")]
    );
    assert_eq!(
        jira.sent("PUT", "/comment/")[0].query,
        [("notifyUsers".to_string(), "false".to_string())],
        "no watcher is told of a renewal"
    );

    let said = jira.seed_comment("OPS-1", ADA, "Any news?", Duration::ZERO);
    let news = plugin.call(keyed("comments", &unit));
    assert_eq!(news["comments"].as_array().unwrap().len(), 1, "{news}");
    assert_eq!(news["comments"][0]["id"], said.to_string());
    assert_eq!(news["comments"][0]["author"], ADA);
    assert_eq!(news["comments"][0]["author_name"], "Ada Lovelace");
    assert_eq!(news["comments"][0]["body"], "Any news?");
    assert!(news["comments"][0]["at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        plugin.call(keyed("comments", &unit)),
        json!({ "comments": [] })
    );

    assert_eq!(plugin.call(keyed("finish", &unit)), json!({ "ok": true }));
    assert_eq!(comments(&jira, "OPS-1"), ["Since Tuesday.", "Any news?"]);
    clean(&jira);
    let stderr = plugin.finish();
    assert!(
        stderr.contains("[jira] claimed issue OPS-1 \"Fix the pump\""),
        "{stderr}"
    );
    assert!(!stderr.contains(TOKEN), "{stderr}");
}

const ANSWER: &str = "Why did it come back? Use the retry path.";

/// A site whose `OPS-1` has a description past afkd's 64 KiB line and a comment after it.
fn long_issue() -> FakeJira {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    jira.edit("OPS-1", |issue| {
        issue.description = common::fake::adf(&"看起来不对 🚨 — the retry path.\n".repeat(3_400));
    });
    jira.seed_comment("OPS-1", ADA, ANSWER, Duration::from_secs(60));
    jira
}

/// The brief is written whole, for its owner alone, and handed over as a `from` entry; its
/// folder goes at `finish`, and at the `release` of a child started since the claim.
#[test]
fn a_brief_over_the_line_is_handed_over_whole_as_a_file() {
    for end in ["finish", "release"] {
        let jira = long_issue();
        let state = TempDir::new(&format!("brief-{end}"));
        let mut plugin = Plugin::armed_in(settings(&jira.url()), state.path());
        let unit = plugin.claim();

        assert_eq!(unit["files"].as_array().unwrap().len(), 1);
        assert_eq!(unit["files"][0]["path"], "task/README.md");
        let file = Path::new(unit["files"][0]["from"].as_str().unwrap());
        let dir = file.parent().unwrap();
        assert_eq!(dir.parent().unwrap(), state.path().join("task-files"));
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let brief = std::fs::read_to_string(file).unwrap();
        assert!(brief.len() > 100 * 1024, "{}", brief.len());
        assert!(!brief.contains("[afkd-jira:"), "nothing is cut");
        assert!(brief.ends_with(ANSWER));
        let field = unit["fields"]["description"].as_str().unwrap();
        assert!(field.ends_with("task/README.md holds it whole]"));

        if end == "release" {
            plugin.finish();
            plugin = Plugin::armed_in(settings(&jira.url()), state.path());
        }
        plugin.call(keyed(end, &unit));
        assert!(!dir.exists(), "{end} deletes the folder");
        clean(&jira);
        plugin.finish();
    }
}

/// With no `state_dir`, or one no file can be written under, the brief is cut and the log
/// says why.
#[test]
fn a_brief_that_cannot_be_written_is_cut() {
    let state = TempDir::new("brief-cut");
    let plain = state.path().join("plain");
    std::fs::write(&plain, b"not a folder").unwrap();
    for (state_dir, why) in [
        (None, "afkd sent no state_dir"),
        (Some(&plain), "cannot write "),
    ] {
        let jira = long_issue();
        let settings = settings(&jira.url());
        let mut plugin = match state_dir {
            Some(dir) => Plugin::armed_in(settings, dir),
            None => Plugin::armed(settings),
        };
        let unit = plugin.claim();
        let brief = unit["files"][0]["text"].as_str().unwrap();
        assert!(brief.ends_with("the rest is not in the task folder]"));
        clean(&jira);
        let stderr = plugin.finish();
        assert!(
            stderr.contains(&format!("OPS-1 is not written whole: {why}")),
            "{stderr}"
        );
        assert!(
            stderr.contains("the brief for OPS-1 was cut to fit"),
            "{stderr}"
        );
    }
}

/// Run each action on the claimed `unit` through `call`.
fn act(jira: &FakeJira, unit: &Value, mut call: impl FnMut(&str, Value) -> Value) {
    let args = |param: &str, value: &str| {
        let mut args = json!({ "site": unit["args"]["site"], "issue": handle(unit) });
        args[param] = json!(value);
        args
    };
    let ok = json!({ "ok": true });

    assert_eq!(call("create_comment", args("body", "Done.")), ok);
    assert_eq!(comments(jira, "OPS-1"), [OURS, "Done."]);

    // Tests run side by side: the key holds the fake's port, so each has a file of its own.
    let key = unit["key"].as_str().unwrap();
    let file = std::env::temp_dir().join(format!(
        "afkd-{}.log",
        key.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
    ));
    std::fs::write(&file, b"all \x00 bytes\r\n").unwrap();
    assert_eq!(
        call("create_attachment", args("file", file.to_str().unwrap())),
        ok
    );
    let name = file.file_name().unwrap().to_str().unwrap().to_string();
    assert_eq!(
        jira.issue("OPS-1").attachments,
        [(name, b"all \x00 bytes\r\n".to_vec())]
    );
    std::fs::remove_file(&file).unwrap();

    assert_eq!(call("move_issue", args("status", "in review")), ok);
    assert_eq!(jira.issue("OPS-1").status, "In Review");
    let writes = jira.sent("POST", "/transitions").len();
    assert_eq!(call("move_issue", args("status", "In Review")), ok);
    assert_eq!(jira.sent("POST", "/transitions").len(), writes);

    // Each status is named once, though two transitions apart from each other lead to it.
    jira.set_transitions(
        "In Review",
        &[
            ("Reopen", "To Do"),
            ("Resume", "In Progress"),
            ("Send back", "To Do"),
        ],
    );
    assert_eq!(
        call("move_issue", args("status", "Done")),
        json!({ "ok": false, "error": "move_issue: no transition leads from In Review to \
                Done; OPS-1 can move to To Do, In Progress" })
    );
    assert_eq!(jira.issue("OPS-1").status, "In Review");
}

#[test]
fn an_armed_child_does_each_action() {
    let (jira, mut plugin, unit) = claimed();
    act(&jira, &unit, |action, args| plugin.action(action, args));
    clean(&jira);
    plugin.finish();
}

#[test]
fn a_one_call_child_does_each_action() {
    let (jira, plugin, unit) = claimed();
    plugin.finish();
    act(&jira, &unit, |action, args| once(action, args).0);
    clean(&jira);
}

#[test]
fn a_scoped_site_is_claimed_and_acted_on() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    let mut plugin = Plugin::armed(settings(&jira.gateway_url("cloud-1")));
    let unit = plugin.claim();
    assert_eq!(unit["fields"]["assignee"], Value::Null);
    assert_eq!(unit["fields"]["parent"], Value::Null);
    act(&jira, &unit, |action, args| once(action, args).0);
    assert_eq!(plugin.call(keyed("finish", &unit)), json!({ "ok": true }));
    assert_eq!(comments(&jira, "OPS-1"), ["Done."]);
    assert!(jira
        .requests()
        .iter()
        .all(|seen| seen.cloud.as_deref() == Some("cloud-1")));
    clean(&jira);
    plugin.finish();
}

#[test]
fn a_gateway_url_without_a_cloud_id_is_refused_at_arming_and_in_a_site() {
    let url = "https://api.atlassian.com";
    let mut plugin = Plugin::spawn();
    assert_eq!(
        plugin.hello(settings(url)),
        json!({ "ok": false, "proto": 2 })
    );
    let stderr = plugin.finish();
    assert!(
        stderr.contains("trigger issue: setting `url`: "),
        "{stderr}"
    );
    assert!(stderr.contains("/ex/jira/<cloudId>"), "{stderr}");

    let (reply, _) = once(
        "create_comment",
        json!({ "site": { "url": url, "email": EMAIL, "token": TOKEN },
                "issue": { "id": "OPS-1", "key": format!("jira:{url}/10001#10002") },
                "body": "x" }),
    );
    assert_eq!(reply["ok"], false);
    let error = reply["error"].as_str().unwrap();
    assert!(
        error.starts_with("create_comment: the jira.Site's url "),
        "{error}"
    );
    assert!(error.contains("/ex/jira/<cloudId>"), "{error}");
}

/// Two cloud ids on one host are two sites.
#[test]
fn one_cloud_ids_key_is_refused_with_anothers_site() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    let (one, two) = (jira.gateway_url("one"), jira.gateway_url("two"));
    let mut plugin = Plugin::armed(settings(&one));
    let unit = plugin.claim();
    let before = jira.requests().len();
    let reply = plugin.action(
        "create_comment",
        json!({ "site": { "url": two, "email": EMAIL, "token": TOKEN },
                "issue": handle(&unit), "body": "x" }),
    );
    assert_eq!(
        reply,
        json!({ "ok": false, "error": format!(
            "create_comment: issue is OPS-1 of {one}, and the jira.Site reaches {two}") })
    );
    assert_eq!(jira.requests().len(), before, "nothing was sent");

    let mut other = Plugin::armed(settings(&two));
    assert_eq!(
        other.call(keyed("release", &unit)),
        json!({ "released": null })
    );
    assert_eq!(jira.requests().len(), before, "nothing was sent");
    clean(&jira);
    plugin.finish();
    other.finish();
}

/// A claim Jira cannot be asked to delete is held, and a later `release` deletes it.
#[test]
fn a_finish_that_cannot_reach_jira_is_held_for_a_release() {
    for status in [429, 503] {
        let (jira, mut plugin, unit) = claimed();
        // A wait past the call's budget, so that nothing retries.
        jira.fail("DELETE", "/comment/", Failure::Status(status, Some(600)), 1);
        assert_eq!(
            plugin.call(keyed("finish", &unit)),
            json!({ "ok": true, "held": true })
        );
        assert_eq!(comments(&jira, "OPS-1"), [OURS]);
        assert_eq!(
            plugin.call(keyed("release", &unit)),
            json!({ "released": true })
        );
        assert_eq!(comments(&jira, "OPS-1"), Vec::<String>::new());
        clean(&jira);
        let stderr = plugin.finish();
        assert!(stderr.contains(&format!("answered {status}")), "{stderr}");
        assert!(
            stderr.contains("[jira] released claim on issue "),
            "{stderr}"
        );
    }
}

/// afkd stops asking, and the log does not say a marker still there was released.
#[test]
fn a_release_jira_refuses_is_reported_and_not_narrated() {
    let (jira, mut plugin, unit) = claimed();
    jira.fail("DELETE", "/comment/", Failure::Status(403, None), 1);
    assert_eq!(
        plugin.call(keyed("release", &unit)),
        json!({ "released": true })
    );
    assert_eq!(comments(&jira, "OPS-1"), [OURS]);
    clean(&jira);
    let stderr = plugin.finish();
    assert!(stderr.contains("answered 403"), "{stderr}");
    assert!(!stderr.contains("released claim on"), "{stderr}");
}

#[test]
fn a_finish_jira_refuses_is_reported_and_one_with_no_marker_is_done() {
    let (jira, mut plugin, unit) = claimed();
    jira.fail("DELETE", "/comment/", Failure::Status(403, None), 1);
    assert_eq!(plugin.call(keyed("finish", &unit)), json!({ "ok": true }));
    jira.edit("OPS-1", |issue| issue.comments.clear());
    assert_eq!(plugin.call(keyed("finish", &unit)), json!({ "ok": true }));
    clean(&jira);
    let stderr = plugin.finish();
    assert_eq!(stderr.matches("answered 403").count(), 1, "{stderr}");
    assert!(!stderr.contains("answered 404"), "{stderr}");
}
