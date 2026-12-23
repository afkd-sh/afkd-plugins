//! The `issue` kind's intake, driven over the wire: which issue a poll claims, and which it
//! leaves. Every leg holds the fake without a fault.

mod common;

use std::time::Duration;

use common::fake::{Beside, Failure, FakeJira, ADA, BASE_URL, RANK_FIELD};
use common::{comments, settings, Plugin};
use serde_json::{json, Value};

const RIVAL: &str = "[afkd-claim] owner=other";
const OURS: &str = "[afkd-claim] owner=afkd-4242";

fn clean(jira: &FakeJira) {
    assert_eq!(jira.faults(), Vec::<String>::new());
}

/// The JQL of the first search.
fn jql(jira: &FakeJira) -> String {
    let search = &jira.sent("GET", "/search/jql")[0];
    let (_, jql) = search.query.iter().find(|(name, _)| name == "jql").unwrap();
    jql.clone()
}

/// Two issues, the later filed ranked above the earlier.
fn two_ranked() -> FakeJira {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    jira.seed_issue("OPS-2", "To Do", "two");
    jira.edit("OPS-1", |issue| issue.rank = 5);
    jira.edit("OPS-2", |issue| issue.rank = 1);
    jira
}

#[test]
fn with_jira_software_the_highest_ranked_issue_is_first() {
    let jira = two_ranked();
    let mut plugin = Plugin::armed(settings(&jira.url()));
    let unit = plugin.claim();
    assert_eq!(unit["id"], "OPS-2");
    assert_eq!(
        jql(&jira),
        format!("project in (\"OPS\") AND status in (\"To Do\") ORDER BY cf[{RANK_FIELD}] ASC")
    );
    assert_eq!(comments(&jira, "OPS-2"), [OURS]);
    assert_eq!(comments(&jira, "OPS-1"), Vec::<String>::new());
    clean(&jira);
    plugin.finish();
}

#[test]
fn without_jira_software_the_oldest_issue_is_first() {
    let jira = two_ranked();
    jira.set_jira_software(false);
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(plugin.claim()["id"], "OPS-1");
    assert!(jql(&jira).ends_with("ORDER BY created ASC"));
    clean(&jira);
    plugin.finish();
}

#[test]
fn a_lost_race_drops_the_marker_and_takes_the_next_issue() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    jira.seed_issue("OPS-2", "To Do", "two");
    jira.beside_next_comment("OPS-1", Beside::Claim(RIVAL.into()));
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(plugin.claim()["id"], "OPS-2");
    assert_eq!(comments(&jira, "OPS-1"), [RIVAL]);
    clean(&jira);
    plugin.finish();
}

/// A claim's marker is sent once: a 429 ends the beat, though the wait it asks for fits the
/// call, since it would leave too little of it to decide the claim.
#[test]
fn a_rate_limited_claim_is_an_idle_beat_that_leaves_no_marker() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    jira.fail("POST", "/comment", Failure::Status(429, Some(38)), 1);
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(
        plugin.call(json!({ "call": "poll" })),
        json!({ "fire": false })
    );
    assert_eq!(jira.sent("POST", "/comment").len(), 1);
    assert_eq!(comments(&jira, "OPS-1"), Vec::<String>::new());
    assert_eq!(plugin.claim()["id"], "OPS-1");
    clean(&jira);
    plugin.finish();
}

/// The search lags: an issue it still offers is read before a marker is posted, and one that
/// moves beside the claim loses its marker.
#[test]
fn an_issue_that_moved_on_is_not_claimed() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "Done", "stale");
    jira.lag_search("OPS-1", "To Do");
    jira.seed_issue("OPS-2", "To Do", "moving");
    jira.beside_next_comment("OPS-2", Beside::Move("In Progress".into()));
    jira.seed_issue("OPS-3", "To Do", "waiting");
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(plugin.claim()["id"], "OPS-3");
    let posted: Vec<String> = jira
        .sent("POST", "/comment")
        .into_iter()
        .map(|seen| seen.path)
        .collect();
    let path = |key: &str| format!("/rest/api/3/issue/{}/comment", jira.issue(key).id);
    assert_eq!(posted, [path("OPS-2"), path("OPS-3")]);
    assert_eq!(comments(&jira, "OPS-2"), Vec::<String>::new());
    clean(&jira);
    plugin.finish();
}

#[test]
fn another_owners_claim_blocks_while_it_lives() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "held");
    jira.seed_issue("OPS-2", "To Do", "abandoned");
    jira.seed_comment("OPS-1", ADA, RIVAL, Duration::from_secs(600));
    jira.seed_comment("OPS-2", ADA, RIVAL, Duration::from_secs(7200));
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(plugin.claim()["id"], "OPS-2");
    assert_eq!(comments(&jira, "OPS-1"), [RIVAL]);
    assert_eq!(comments(&jira, "OPS-2"), [RIVAL, OURS]);
    clean(&jira);
    plugin.finish();
}

/// Both the search and an issue's comments come in pages: a claim on a later page still
/// blocks, an issue on a later page is still found, and its brief holds every comment.
#[test]
fn issues_and_comments_are_read_past_one_page() {
    let jira = FakeJira::start();
    jira.set_page_size(2);
    let minute = Duration::from_secs(60);
    for key in ["OPS-1", "OPS-2", "OPS-3"] {
        jira.seed_issue(key, "To Do", "busy");
        for n in 1..=4 {
            jira.seed_comment(key, ADA, &format!("said {n}"), minute * (10 - n));
        }
    }
    jira.seed_comment("OPS-1", ADA, RIVAL, minute);
    jira.seed_comment("OPS-2", ADA, RIVAL, minute);
    let mut plugin = Plugin::armed(settings(&jira.url()));
    let unit = plugin.claim();
    assert_eq!(unit["id"], "OPS-3");
    let brief = unit["files"][0]["text"].as_str().unwrap();
    for n in 1..=4 {
        assert!(brief.contains(&format!("said {n}")), "{brief}");
    }
    assert_eq!(unit["seen"].as_array().unwrap().len(), 5, "the claim too");
    clean(&jira);
    plugin.finish();
}

#[test]
fn a_first_read_that_fails_is_an_idle_beat() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    jira.fail("GET", "/myself", Failure::Status(403, None), 1);
    let mut plugin = Plugin::armed(settings(&jira.url()));
    assert_eq!(
        plugin.call(json!({ "call": "poll" })),
        json!({ "fire": false })
    );
    assert_eq!(plugin.claim()["id"], "OPS-1");
    clean(&jira);
    let stderr = plugin.finish();
    assert!(
        stderr.contains("answered 403: injected"),
        "the failure is said: {stderr}"
    );
}

/// A scoped token's url goes through the gateway, and the link a person opens is the site's
/// own.
#[test]
fn a_scoped_url_claims_and_links_to_the_sites_base_url() {
    let jira = FakeJira::start();
    jira.seed_issue("OPS-1", "To Do", "one");
    let url = jira.gateway_url("cloud-1");
    let mut plugin = Plugin::armed(settings(&url));
    let unit = plugin.claim();
    assert_eq!(unit["fields"]["url"], format!("{BASE_URL}/browse/OPS-1"));
    let key = unit["key"].as_str().unwrap();
    assert!(key.starts_with(&format!("jira:{url}/")), "{key}");
    assert!(jira
        .requests()
        .iter()
        .all(|seen| seen.cloud.as_deref() == Some("cloud-1")));
    assert_eq!(unit["args"]["site"]["url"], Value::from(url));
    clean(&jira);
    plugin.finish();
}
