//! The calls of Jira Cloud's REST API, version 3, that the plugin makes, each retried within
//! the call's deadline, and what of each reply it reads.
//!
//! A request Jira may safely see twice is sent again after a 429, a 5xx or no answer; a
//! `POST` only after a 429, which says Jira did nothing with it, and a claim's marker not at
//! all. Every path is built from numeric ids, so no text of an issue's or a slot's reaches
//! one.

use std::time::{Duration, Instant, SystemTime};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::adf;
use crate::claim::ClaimMarker;
use crate::error::JiraError;
use crate::http::{Http, Method};
use crate::multipart;
use crate::rfc3339;
use crate::site::Site;

/// The custom field type of Jira Software's rank.
const RANK_TYPE: &str = "com.pyxis.greenhopper.jira:gh-lexo-rank";

/// What of an issue is read.
const ISSUE_FIELDS: &str =
    "summary,description,status,project,issuetype,labels,priority,assignee,parent,attachment";

/// How many comments or search results a page is asked to hold.
const PAGE: &str = "100";

/// How much of the call must be left after the pause for another try to be worth sending.
const RETRY_MARGIN: Duration = Duration::from_secs(2);

/// The most of a refusal's own words an error keeps.
const MESSAGE_CHARS: usize = 500;

/// The account the client reaches Jira as.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Account {
    #[serde(rename = "accountId")]
    pub(crate) id: String,
    #[serde(default, rename = "displayName")]
    pub(crate) name: String,
}

/// A comment on an issue, its body as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Comment {
    pub(crate) id: u64,
    /// The author's account id and display name, both `""` when Jira names none.
    pub(crate) author: String,
    pub(crate) author_name: String,
    pub(crate) text: String,
    pub(crate) created: SystemTime,
    pub(crate) updated: SystemTime,
}

impl Comment {
    /// The comment as the claim decision sees it.
    pub(crate) fn marker(&self) -> ClaimMarker {
        ClaimMarker {
            id: self.id,
            posted_at: self.created,
            renewed_at: self.updated,
            text: self.text.clone(),
        }
    }
}

/// An issue as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Issue {
    pub(crate) id: u64,
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) status: String,
    /// Its project's key.
    pub(crate) project: String,
    pub(crate) kind: String,
    pub(crate) labels: Vec<String>,
    pub(crate) priority: Option<String>,
    pub(crate) assignee: Option<String>,
    pub(crate) parent: Option<String>,
    /// The file names of its attachments.
    pub(crate) attachments: Vec<String>,
}

/// A transition out of an issue's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Transition {
    pub(crate) id: String,
    /// The name of the status it leads to.
    pub(crate) to: String,
}

/// One page of a search: the ids it found, in order, and the token of the next page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) ids: Vec<u64>,
    pub(crate) next: Option<String>,
}

#[derive(Deserialize)]
struct RawComment {
    id: String,
    author: Option<Account>,
    #[serde(default)]
    body: Value,
    created: String,
    updated: Option<String>,
}

#[derive(Deserialize)]
struct CommentPage {
    comments: Vec<RawComment>,
    #[serde(default)]
    total: usize,
}

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

/// What is read of an issue's project or parent.
#[derive(Deserialize)]
struct Keyed {
    key: String,
}

#[derive(Deserialize)]
struct Attachment {
    filename: String,
}

#[derive(Deserialize)]
struct RawFields {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    description: Value,
    status: Named,
    project: Keyed,
    issuetype: Option<Named>,
    #[serde(default)]
    labels: Vec<String>,
    priority: Option<Named>,
    assignee: Option<Account>,
    parent: Option<Keyed>,
    #[serde(default)]
    attachment: Vec<Attachment>,
}

#[derive(Deserialize)]
struct RawIssue {
    id: String,
    key: String,
    fields: RawFields,
}

#[derive(Deserialize)]
struct RawFound {
    id: String,
}

#[derive(Deserialize)]
struct SearchPage {
    #[serde(default)]
    issues: Vec<RawFound>,
    #[serde(default, rename = "nextPageToken")]
    next: Option<String>,
}

#[derive(Deserialize)]
struct FieldSchema {
    custom: Option<String>,
    #[serde(rename = "customId")]
    custom_id: Option<u64>,
}

#[derive(Deserialize)]
struct Field {
    schema: Option<FieldSchema>,
}

#[derive(Deserialize)]
struct RawTransition {
    id: String,
    to: Named,
}

#[derive(Deserialize)]
struct Transitions {
    transitions: Vec<RawTransition>,
}

#[derive(Deserialize)]
struct ServerInfo {
    #[serde(rename = "baseUrl")]
    base_url: String,
}

/// The id `text` writes, as a reply of `stage` gave it.
fn id(stage: &'static str, text: &str) -> Result<u64, JiraError> {
    text.parse().map_err(|_| JiraError::Decode {
        stage,
        reason: format!("{text:?} is no id"),
    })
}

fn comment(stage: &'static str, raw: RawComment) -> Result<Comment, JiraError> {
    let time = |text: &str| {
        rfc3339::parse(text).ok_or_else(|| JiraError::Decode {
            stage,
            reason: format!("{text:?} is no time"),
        })
    };
    let created = time(&raw.created)?;
    let (author, author_name) = raw.author.map_or_else(Default::default, |a| (a.id, a.name));
    Ok(Comment {
        id: id(stage, &raw.id)?,
        author,
        author_name,
        text: adf::to_text(&raw.body),
        created,
        updated: raw.updated.as_deref().map_or(Ok(created), time)?,
    })
}

/// What a refusal's body says, when it is Jira's `errorMessages` and `errors`.
fn said(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).ok()?;
    let messages = body["errorMessages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string);
    let fields = body["errors"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(field, why)| Some(format!("{field}: {}", why.as_str()?)));
    let said = messages.chain(fields).collect::<Vec<_>>().join("; ");
    (!said.is_empty()).then(|| said.chars().take(MESSAGE_CHARS).collect())
}

/// The stage a comment is posted under.
const POST_COMMENT: &str = "post comment";

/// The body of the success reply `body` of `stage`, read as a `T`.
fn decode<T: DeserializeOwned>(stage: &'static str, body: &str) -> Result<T, JiraError> {
    serde_json::from_str(body).map_err(|e| JiraError::Decode {
        stage,
        reason: e.to_string(),
    })
}

/// The path of the issue's comments, and the body that posts `text` as one more.
fn new_comment(issue: u64, text: &str) -> (String, String) {
    let body = json!({ "body": adf::to_doc(text) }).to_string();
    (format!("issue/{issue}/comment"), body)
}

/// The id of the comment the reply `body` says was posted.
fn posted_id(body: &str) -> Result<u64, JiraError> {
    let posted: RawFound = decode(POST_COMMENT, body)?;
    id(POST_COMMENT, &posted.id)
}

/// A client of one site's REST API.
pub(crate) struct Client {
    http: Http,
}

impl Client {
    /// A client reaching `site` as its account.
    pub(crate) fn new(site: &Site) -> Self {
        Self {
            http: Http::new(site),
        }
    }

    /// Set (or, with `None`, clear) the current call's deadline, which every request is
    /// clipped to and no retry goes past. Without one, nothing is retried.
    pub(crate) fn set_deadline(&self, deadline: Option<Instant>) {
        self.http.set_deadline(deadline);
    }

    /// Send `method` to the API path `path` once, and return the body of its success reply.
    fn send_once(
        &self,
        stage: &'static str,
        method: Method<'_>,
        path: &str,
    ) -> Result<String, JiraError> {
        let path = format!("/rest/api/3/{path}");
        let reply = self.http.send(stage, method, &path)?;
        if (200..300).contains(&reply.status) {
            return Ok(reply.body);
        }
        Err(JiraError::Status {
            stage,
            status: reply.status,
            retry_after: reply.retry_after,
            message: said(&reply.body),
        })
    }

    /// [`Self::send_once`], sent again while that may help and the call has room.
    fn request(
        &self,
        stage: &'static str,
        method: Method<'_>,
        path: &str,
    ) -> Result<String, JiraError> {
        let repeatable = !matches!(method, Method::Post(_) | Method::Upload { .. });
        let mut wait = Duration::from_secs(1);
        loop {
            let error = match self.send_once(stage, method, path) {
                Ok(body) => return Ok(body),
                Err(error) => error,
            };
            let again = error.status() == Some(429) || (repeatable && error.transient());
            let pause = error.retry_after().unwrap_or(wait);
            let room = self
                .http
                .time_left()
                .is_some_and(|left| left > pause.saturating_add(RETRY_MARGIN));
            if !again || !room {
                return Err(error);
            }
            std::thread::sleep(pause);
            wait = wait.saturating_mul(2);
        }
    }

    /// [`Self::request`], its reply read as a `T`.
    fn read<T: DeserializeOwned>(
        &self,
        stage: &'static str,
        method: Method<'_>,
        path: &str,
    ) -> Result<T, JiraError> {
        decode(stage, &self.request(stage, method, path)?)
    }

    /// The account the client reaches Jira as.
    pub(crate) fn myself(&self) -> Result<Account, JiraError> {
        self.read("read account", Method::Get(&[]), "myself")
    }

    /// The address a person opens the site at, with no trailing `/`.
    pub(crate) fn base_url(&self) -> Result<String, JiraError> {
        let info: ServerInfo = self.read("read server info", Method::Get(&[]), "serverInfo")?;
        Ok(info.base_url.trim_end_matches('/').to_string())
    }

    /// The number of Jira Software's rank field, `None` on a site without it.
    pub(crate) fn rank_field(&self) -> Result<Option<u64>, JiraError> {
        let fields: Vec<Field> = self.read("read fields", Method::Get(&[]), "field")?;
        Ok(fields
            .into_iter()
            .filter_map(|field| field.schema)
            .find(|schema| schema.custom.as_deref() == Some(RANK_TYPE))
            .and_then(|schema| schema.custom_id))
    }

    /// The page of the issues `jql` finds that `page` names, the first with `None`.
    pub(crate) fn search(&self, jql: &str, page: Option<&str>) -> Result<Found, JiraError> {
        const STAGE: &str = "search issues";
        let mut query = vec![("jql", jql), ("maxResults", PAGE)];
        if let Some(page) = page {
            query.push(("nextPageToken", page));
        }
        let found: SearchPage = self.read(STAGE, Method::Get(&query), "search/jql")?;
        Ok(Found {
            ids: found
                .issues
                .iter()
                .map(|issue| id(STAGE, &issue.id))
                .collect::<Result<_, _>>()?,
            next: found.next,
        })
    }

    /// The issue `issue` as it is now.
    pub(crate) fn issue(&self, issue: u64) -> Result<Issue, JiraError> {
        const STAGE: &str = "read issue";
        let query = [("fields", ISSUE_FIELDS)];
        let raw: RawIssue = self.read(STAGE, Method::Get(&query), &format!("issue/{issue}"))?;
        let fields = raw.fields;
        Ok(Issue {
            id: id(STAGE, &raw.id)?,
            key: raw.key,
            title: fields.summary,
            description: adf::to_text(&fields.description),
            status: fields.status.name,
            project: fields.project.key,
            kind: fields.issuetype.map_or_else(String::new, |t| t.name),
            labels: fields.labels,
            priority: fields.priority.map(|p| p.name),
            assignee: fields.assignee.map(|a| a.name),
            parent: fields.parent.map(|p| p.key),
            attachments: fields.attachment.into_iter().map(|a| a.filename).collect(),
        })
    }

    /// Every comment on the issue, oldest first.
    pub(crate) fn comments(&self, issue: u64) -> Result<Vec<Comment>, JiraError> {
        const STAGE: &str = "read comments";
        let path = format!("issue/{issue}/comment");
        let mut comments = Vec::new();
        loop {
            let from = comments.len().to_string();
            let query = [
                ("startAt", from.as_str()),
                ("maxResults", PAGE),
                ("orderBy", "created"),
            ];
            let page: CommentPage = self.read(STAGE, Method::Get(&query), &path)?;
            let last = page.comments.is_empty();
            for raw in page.comments {
                comments.push(comment(STAGE, raw)?);
            }
            if last || comments.len() >= page.total {
                return Ok(comments);
            }
        }
    }

    /// Post `text` on the issue, and return the comment's id.
    pub(crate) fn add_comment(&self, issue: u64, text: &str) -> Result<u64, JiraError> {
        let (path, body) = new_comment(issue, text);
        posted_id(&self.request(POST_COMMENT, Method::Post(body.as_bytes()), &path)?)
    }

    /// Post a claim's marker `text` on the issue, and return the comment's id. It is sent
    /// once: a wait and another try would eat the time the call keeps to decide the claim,
    /// and leave a live marker nothing could delete.
    pub(crate) fn add_marker(&self, issue: u64, text: &str) -> Result<u64, JiraError> {
        let (path, body) = new_comment(issue, text);
        posted_id(&self.send_once(POST_COMMENT, Method::Post(body.as_bytes()), &path)?)
    }

    /// Write `text` in place of the comment `comment` on the issue, telling no watcher: only
    /// a claim's marker is rewritten.
    pub(crate) fn edit_comment(
        &self,
        issue: u64,
        comment: u64,
        text: &str,
    ) -> Result<(), JiraError> {
        let body = json!({ "body": adf::to_doc(text) }).to_string();
        let path = format!("issue/{issue}/comment/{comment}?notifyUsers=false");
        self.request("edit comment", Method::Put(body.as_bytes()), &path)?;
        Ok(())
    }

    /// Delete the comment `comment` on the issue. One already gone is deleted.
    pub(crate) fn delete_comment(&self, issue: u64, comment: u64) -> Result<(), JiraError> {
        let path = format!("issue/{issue}/comment/{comment}");
        match self.request("delete comment", Method::Delete, &path) {
            Err(error) if error.status() != Some(404) => Err(error),
            _ => Ok(()),
        }
    }

    /// The transitions out of the issue's status.
    pub(crate) fn transitions(&self, issue: u64) -> Result<Vec<Transition>, JiraError> {
        let path = format!("issue/{issue}/transitions");
        let found: Transitions = self.read("read transitions", Method::Get(&[]), &path)?;
        Ok(found
            .transitions
            .into_iter()
            .map(|t| Transition {
                id: t.id,
                to: t.to.name,
            })
            .collect())
    }

    /// Take the issue through the transition `transition`.
    pub(crate) fn transition(&self, issue: u64, transition: &str) -> Result<(), JiraError> {
        let body = json!({ "transition": { "id": transition } }).to_string();
        let path = format!("issue/{issue}/transitions");
        self.request("move issue", Method::Post(body.as_bytes()), &path)?;
        Ok(())
    }

    /// Attach the file `name` of `bytes` to the issue.
    pub(crate) fn attach(&self, issue: u64, name: &str, bytes: &[u8]) -> Result<(), JiraError> {
        let (content_type, body) = multipart::form("file", name, bytes);
        let upload = Method::Upload {
            content_type: &content_type,
            body: &body,
        };
        self.request("attach file", upload, &format!("issue/{issue}/attachments"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Failure, FakeJira, EMAIL, TOKEN};

    fn client(jira: &FakeJira) -> Client {
        let site = Site::new(&jira.url(), EMAIL.into(), TOKEN.into()).unwrap();
        let client = Client::new(&site);
        client.set_deadline(Some(Instant::now() + Duration::from_secs(30)));
        client
    }

    /// A read is sent again after a 429, a 5xx and a dropped connection.
    #[test]
    fn a_read_is_retried_past_a_rate_limit_and_an_outage() {
        let jira = FakeJira::start();
        jira.fail("GET", "myself", Failure::Status(429, Some(0)), 1);
        jira.fail("GET", "myself", Failure::Status(503, Some(0)), 1);
        jira.fail("GET", "myself", Failure::Drop, 1);
        assert_eq!(client(&jira).myself().unwrap().name, "afkd bot");
        assert_eq!(jira.requests().len(), 4);
    }

    /// A `POST` is sent again after a 429 alone, so no comment is posted twice.
    #[test]
    fn a_post_is_retried_on_a_rate_limit_only() {
        let jira = FakeJira::start();
        let issue = jira.seed_issue("OPS-1", "To Do", "one").parse().unwrap();
        jira.fail("POST", "comment", Failure::Status(429, Some(0)), 1);
        client(&jira).add_comment(issue, "once").unwrap();
        assert_eq!(jira.issue("OPS-1").comments.len(), 1);
        for failure in [Failure::Status(503, Some(0)), Failure::Drop] {
            let before = jira.requests().len();
            jira.fail("POST", "comment", failure, 1);
            assert!(client(&jira).add_comment(issue, "again").is_err());
            assert_eq!(jira.requests().len(), before + 1, "{failure:?}");
        }
        assert_eq!(jira.faults(), Vec::<String>::new());
    }

    /// Nothing is retried outside a call, or when the wait asked for would not fit in it.
    #[test]
    fn a_retry_stays_inside_the_calls_deadline() {
        let jira = FakeJira::start();
        jira.fail("GET", "myself", Failure::Status(429, Some(60)), 1);
        let error = client(&jira).myself().unwrap_err();
        assert_eq!(error.status(), Some(429));
        assert_eq!(
            error.to_string(),
            "jira read account: answered 429: injected"
        );
        let outside = client(&jira);
        outside.set_deadline(None);
        jira.fail("GET", "myself", Failure::Status(503, Some(0)), 1);
        assert!(outside.myself().is_err());
        assert_eq!(jira.requests().len(), 2);
    }

    /// Comments come whole past one page, oldest first, with their text and times.
    #[test]
    fn comments_are_read_past_one_page() {
        let jira = FakeJira::start();
        jira.set_page_size(2);
        let issue = jira.seed_issue("OPS-1", "To Do", "one").parse().unwrap();
        for n in (0..5).rev() {
            let age = Duration::from_secs(60 * (n + 1));
            jira.seed_comment("OPS-1", crate::fake::ADA, &format!("監視 {n}\nmore"), age);
        }
        let comments = client(&jira).comments(issue).unwrap();
        let texts: Vec<&str> = comments.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "監視 4\n\nmore",
                "監視 3\n\nmore",
                "監視 2\n\nmore",
                "監視 1\n\nmore",
                "監視 0\n\nmore"
            ]
        );
        assert_eq!(comments[0].author_name, "Ada Lovelace");
        assert!(comments[0].created < comments[4].created);
        assert_eq!(jira.requests().len(), 3);
        assert_eq!(jira.faults(), Vec::<String>::new());
    }

    /// The reply Atlassian's document records for `method` on `path` answered `status`.
    fn recorded(method: &str, path: &str, status: &str) -> Value {
        let document: Value = serde_json::from_str(include_str!("../tests/openapi.json")).unwrap();
        let reply = &document["paths"][path][method]["responses"][status];
        let example = reply["content"]["application/json"]["example"].as_str();
        serde_json::from_str(example.expect("a recorded example")).unwrap()
    }

    /// The client's own decoding reads the replies Atlassian records.
    #[test]
    fn atlassians_recorded_replies_are_read() {
        const ISSUE: &str = "/rest/api/3/issue/{issueIdOrKey}";
        let comment = format!("{ISSUE}/comment");
        let transitions = format!("{ISSUE}/transitions");
        let jira = FakeJira::start();
        let client = client(&jira);
        let replay = |status: u16, body: Value| jira.replay_next(status, &body.to_string());
        // 2021-01-17T12:34:00Z, and 2021-01-18T23:45:00Z.
        let created = SystemTime::UNIX_EPOCH + Duration::from_secs(1_610_886_840);
        let updated = SystemTime::UNIX_EPOCH + Duration::from_secs(1_611_013_500);
        let lorem = "Lorem ipsum dolor sit amet";

        replay(200, recorded("get", "/rest/api/3/myself", "200"));
        let account = client.myself().unwrap();
        assert_eq!(account.id, "5b10a2844c20165700ede21g");
        assert_eq!(account.name, "Mia Krystof");

        replay(200, recorded("get", "/rest/api/3/serverInfo", "200"));
        assert_eq!(
            client.base_url().unwrap(),
            "https://your-domain.atlassian.net"
        );

        // Neither field Atlassian records is the rank field.
        replay(200, recorded("get", "/rest/api/3/field", "200"));
        assert_eq!(client.rank_field().unwrap(), None);

        replay(200, recorded("get", "/rest/api/3/search/jql", "200"));
        let found = client.search("project = EX", None).unwrap();
        assert_eq!((found.ids, found.next), (vec![10002], None));

        // Atlassian's recorded issue has no `status`, which every issue of a site has, so
        // one is added here.
        let mut recorded_issue = recorded("get", ISSUE, "200");
        recorded_issue["fields"]["status"] = json!({ "name": "To Do" });
        replay(200, recorded_issue);
        let issue = client.issue(10002).unwrap();
        assert_eq!((issue.id, issue.key.as_str()), (10002, "ED-1"));
        assert_eq!(issue.project, "EX");
        assert_eq!(issue.description, "Main order flow broken");
        assert_eq!(issue.attachments, ["picture.jpg"]);

        replay(200, recorded("get", &comment, "200"));
        let comments = client.comments(10002).unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].id, 10000);
        assert_eq!(comments[0].author, "5b10a2844c20165700ede21g");
        assert_eq!(comments[0].author_name, "Mia Krystof");
        assert!(comments[0].text.starts_with(lorem), "{}", comments[0].text);
        assert_eq!(
            (comments[0].created, comments[0].updated),
            (created, updated)
        );

        replay(201, recorded("post", &comment, "201"));
        assert_eq!(client.add_comment(10002, "posted").unwrap(), 10000);

        replay(200, recorded("get", &transitions, "200"));
        let found = client.transitions(10002).unwrap();
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|t| (t.id.as_str(), t.to.as_str()))
            .collect();
        assert_eq!(found, [("2", "In Progress"), ("711", "Closed")]);
    }

    /// Jira's own words are kept, both forms of them, and a body that is not Jira's is not.
    #[test]
    fn a_refusal_keeps_what_jira_said() {
        assert_eq!(
            said(r#"{"errorMessages":["no"],"errors":{"resolution":"required"}}"#),
            Some("no; resolution: required".to_string())
        );
        for body in ["", "<html>", r#"{"errorMessages":[],"errors":{}}"#] {
            assert_eq!(said(body), None, "{body}");
        }
    }
}
