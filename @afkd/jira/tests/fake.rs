//! The stand-in holds what it is asked to the OpenAPI document: a path, a field or a status
//! the document does not list is a fault, and a failure a test injects is not.

mod common;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use common::fake::{Failure, FakeJira, EMAIL, TOKEN};
use serde_json::{json, Value};

/// Send `method` to `path` of `jira` as the configured account and return the status, or
/// `None` when no reply came.
fn send(jira: &FakeJira, method: &str, path: &str, body: Option<Value>) -> Option<u16> {
    let auth = format!("Basic {}", STANDARD.encode(format!("{EMAIL}:{TOKEN}")));
    let url = format!("{}{path}", jira.url());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let reply = match method {
        "GET" => agent.get(&url).header("Authorization", &auth).call(),
        "DELETE" => agent.delete(&url).header("Authorization", &auth).call(),
        _ => agent
            .post(&url)
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .send(body.unwrap_or_default().to_string()),
    };
    reply.ok().map(|reply| reply.status().as_u16())
}

#[test]
fn what_the_document_holds_faults_nothing() {
    let jira = FakeJira::start();
    let id = jira.seed_issue("OPS-1", "To Do", "one");
    assert_eq!(send(&jira, "GET", "/rest/api/3/myself", None), Some(200));
    let comment = json!({ "body": common::fake::adf("hello") });
    let path = format!("/rest/api/3/issue/{id}/comment");
    assert_eq!(send(&jira, "POST", &path, Some(comment)), Some(201));
    assert_eq!(
        send(&jira, "GET", "/rest/api/3/issue/99/comment", None),
        Some(404),
        "a listed refusal"
    );
    assert_eq!(jira.faults(), Vec::<String>::new());
}

#[test]
fn an_undocumented_path_query_or_field_faults() {
    let jira = FakeJira::start();
    let id = jira.seed_issue("OPS-1", "To Do", "one");
    let comment = format!("/rest/api/3/issue/{id}/comment");
    let transitions = format!("/rest/api/3/issue/{id}/transitions");
    for (method, path, body, fault) in [
        (
            "GET",
            "/rest/api/3/search".to_string(),
            None,
            "is no operation",
        ),
        ("DELETE", comment.clone(), None, "is no operation"),
        (
            "GET",
            "/rest/api/3/myself?verbose=true".to_string(),
            None,
            "sends the unlisted query parameter `verbose`",
        ),
        (
            "POST",
            comment,
            Some(json!({ "body": {}, "internal": true })),
            "sends the unlisted body field `internal`",
        ),
        (
            "POST",
            transitions,
            Some(json!({ "transition": { "id": "11", "to": {}, "named": "x" } })),
            "sends the unlisted body field `transition.named`",
        ),
    ] {
        assert_eq!(send(&jira, method, &path, body), Some(400), "{path}");
        let faults = jira.faults();
        let last = faults.last().expect("a fault");
        assert!(last.ends_with(fault), "{last} should end {fault}");
    }
    assert_eq!(jira.faults().len(), 5);
}

#[test]
fn an_undocumented_status_faults() {
    let jira = FakeJira::start();
    jira.misanswer("GET", "myself", 418, Value::Null);
    assert_eq!(send(&jira, "GET", "/rest/api/3/myself", None), Some(400));
    assert_eq!(
        jira.faults(),
        ["GET /rest/api/3/myself was answered an unlisted 418"]
    );
}

#[test]
fn an_undocumented_reply_field_faults() {
    let jira = FakeJira::start();
    let myself = json!({ "accountId": "1", "nickname": "bot" });
    jira.misanswer("GET", "myself", 200, myself);
    let fields = json!([{ "schema": { "type": "any", "customID": 10019 } }]);
    jira.misanswer("GET", "field", 200, fields);
    for path in ["/rest/api/3/myself", "/rest/api/3/field"] {
        assert_eq!(send(&jira, "GET", path, None), Some(400), "{path}");
    }
    assert_eq!(
        jira.faults(),
        [
            "GET /rest/api/3/myself was answered the unlisted body field `nickname`",
            "GET /rest/api/3/field was answered the unlisted body field `schema.customID`",
        ]
    );
}

#[test]
fn an_injected_failure_is_no_fault() {
    let jira = FakeJira::start();
    jira.fail("GET", "myself", Failure::Status(429, Some(1)), 1);
    jira.fail("GET", "myself", Failure::Status(503, None), 1);
    jira.fail("GET", "myself", Failure::Drop, 1);
    let myself = "/rest/api/3/myself";
    assert_eq!(send(&jira, "GET", myself, None), Some(429));
    assert_eq!(send(&jira, "GET", myself, None), Some(503));
    assert_eq!(send(&jira, "GET", myself, None), None, "dropped");
    assert_eq!(send(&jira, "GET", myself, None), Some(200));
    let injected: Vec<bool> = jira.requests().iter().map(|seen| seen.injected).collect();
    assert_eq!(injected, [true, true, true, false]);
    jira.set_down(true);
    assert_eq!(send(&jira, "GET", myself, None), None);
    assert_eq!(jira.faults(), Vec::<String>::new());
}
