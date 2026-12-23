//! A stateful stand-in for one Jira Cloud site on a loopback socket, over the issues,
//! comments, transitions and attachments a test seeds and then reads back. std and
//! `serde_json` only, and nothing from the plugin crate, so the drift gate can
//! `#[path]`-include it.
//!
//! **Every request and reply is held to Atlassian's OpenAPI document.** `tests/openapi.json`
//! is that document trimmed to what the plugin calls (`tools/@afkd/jira/trim_openapi.py`).
//! What is checked of a request: its path and method, the names of its query parameters, its
//! body's media type and the names of its JSON body's fields. Of a reply: its status, and the
//! names of its JSON body's fields against the schema the operation gives that status. Names
//! alone are checked, not the types of values, and where the document leaves an object
//! free-form, as it does an issue's `fields`, nothing under it is; nor is the body of a status
//! it gives no schema, as it gives no refusal one. Each fault is answered 400 and recorded in
//! [`FakeJira::faults`], which every leg holds empty.
//!
//! Two replies are held to nothing: a failure a test injects, a 429, a 5xx or a dropped
//! connection, which is marked so, and one a test replays from the document itself
//! ([`FakeJira::replay_next`]).
//!
//! The rest is what Jira does that the plugin depends on: the account's email and API token
//! as Basic auth, anything else a 401; numeric ids; times as `2026-12-23T10:00:00.000+0000`;
//! rich text as Atlassian Document Format; comments and search results in pages; a transition
//! only where the workflow has one; an upload only with `X-Atlassian-Token: no-check`; and a
//! site behind `/ex/jira/<cloudId>` answering as the site itself does. Its `/search/jql`
//! takes the one form of JQL the plugin writes, and can lag behind an issue as Jira's does
//! ([`FakeJira::lag_search`]).

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// The account the plugin is configured with.
pub const EMAIL: &str = "afkd@acme.example";
/// Its API token.
pub const TOKEN: &str = "ATATT3xFfGF0-SECRET-9c1e";
/// Its account id.
pub const ACCOUNT: &str = "712020:afkd";
/// Another person's account id.
pub const ADA: &str = "712020:ada";
/// The `baseUrl` the site says it is at.
pub const BASE_URL: &str = "https://acme.atlassian.net";
/// The id of the rank field a site with Jira Software has.
pub const RANK_FIELD: u64 = 10019;
/// The statuses of the workflow, in order.
pub const STATUSES: &[&str] = &["To Do", "In Progress", "In Review", "Done"];

/// The trimmed OpenAPI document.
const OPENAPI: &str = include_str!("../openapi.json");

/// A failure a test injects in place of the reply Jira would give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// This status, with a `Retry-After` of that many seconds if there is one.
    Status(u16, Option<u64>),
    /// The connection closed with no reply.
    Drop,
}

/// What happens beside the next comment posted on an issue, as another writer would do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beside {
    /// Another claim lands first, a second older than the one being posted.
    Claim(String),
    /// The issue is moved to this status.
    Move(String),
}

/// A comment on an issue.
#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub id: u64,
    /// The author's account id.
    pub author: String,
    /// Its body, as ADF.
    pub body: Value,
    /// When it was posted and last written, in epoch milliseconds.
    pub created: u64,
    pub updated: u64,
}

impl Comment {
    /// Its text: every text node, a line a paragraph.
    pub fn text(&self) -> String {
        plain(&self.body)
    }
}

/// An issue.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub id: u64,
    pub key: String,
    pub summary: String,
    /// The description as ADF, or `null`.
    pub description: Value,
    pub status: String,
    pub kind: String,
    pub labels: Vec<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub parent: Option<String>,
    /// Its place in the backlog: a lower one ranks higher.
    pub rank: u64,
    pub created: u64,
    pub comments: Vec<Comment>,
    /// Each attachment's name and bytes.
    pub attachments: Vec<(String, Vec<u8>)>,
}

impl Issue {
    /// Its project's key.
    pub fn project(&self) -> &str {
        self.key.split_once('-').map_or("", |(project, _)| project)
    }
}

/// One request as the fake saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub method: String,
    /// The path after any `/ex/jira/<cloudId>`.
    pub path: String,
    /// The cloud id the path named, if it named one.
    pub cloud: Option<String>,
    pub query: Vec<(String, String)>,
    /// The JSON body, or `null`.
    pub body: Value,
    /// Whether the reply was a failure a test injected.
    pub injected: bool,
}

struct State {
    issues: Vec<Issue>,
    next_id: u64,
    jira_software: bool,
    page_size: usize,
    /// Statuses the search still believes, by issue key.
    lagging: HashMap<String, String>,
    /// The transitions out of a status: each one's name and the status it leads to. A status
    /// not named here leads to every other.
    workflow: HashMap<String, Vec<(String, String)>>,
    failures: Vec<(String, String, Failure, usize)>,
    misanswers: Vec<(String, String, u16, Value)>,
    replay: Option<(u16, String)>,
    beside: Vec<(String, Beside)>,
    down: bool,
    faults: Vec<String>,
    requests: Vec<Seen>,
}

/// One Jira site.
pub struct FakeJira {
    port: u16,
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The time now, in epoch milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock past 1970")
        .as_millis() as u64
}

/// `ms` as Jira writes a time, `2026-12-23T10:00:00.000+0000`.
pub fn jira_time(ms: u64) -> String {
    let (seconds, millis) = (ms / 1000, ms % 1000);
    let (days, of_day) = ((seconds / 86_400) as i64, seconds % 86_400);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}+0000",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// The document saying `text`, a paragraph a line.
pub fn adf(text: &str) -> Value {
    let paragraphs: Vec<Value> = text
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                json!({ "type": "paragraph" })
            } else {
                json!({ "type": "paragraph", "content": [{ "type": "text", "text": line }] })
            }
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": paragraphs })
}

/// Every text node of `doc`, a line a block and a hard break.
fn plain(doc: &Value) -> String {
    let inner = || doc["content"].as_array().into_iter().flatten();
    match doc["type"].as_str() {
        Some("text") => doc["text"].as_str().unwrap_or_default().to_string(),
        Some("hardBreak") => "\n".to_string(),
        Some("doc") => inner().map(plain).collect::<Vec<_>>().join("\n"),
        _ => inner().map(plain).collect(),
    }
}

impl FakeJira {
    /// An empty site with Jira Software, listening.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the fake");
        let port = listener.local_addr().expect("the fake's address").port();
        let state = Arc::new(Mutex::new(State {
            issues: Vec::new(),
            next_id: 10_000,
            jira_software: true,
            page_size: 50,
            lagging: HashMap::new(),
            workflow: HashMap::new(),
            failures: Vec::new(),
            misanswers: Vec::new(),
            replay: None,
            beside: Vec::new(),
            down: false,
            faults: Vec::new(),
            requests: Vec::new(),
        }));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            let document: Arc<Value> =
                Arc::new(serde_json::from_str(OPENAPI).expect("openapi.json is JSON"));
            for stream in listener.incoming().flatten() {
                let (state, document) = (Arc::clone(&shared), Arc::clone(&document));
                thread::spawn(move || serve(stream, &state, &document));
            }
        });
        Self { port, state }
    }

    /// The site's url, for a token without scopes.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The url of the site behind the gateway as `cloud`, for a scoped token.
    pub fn gateway_url(&self, cloud: &str) -> String {
        format!("{}/ex/jira/{cloud}", self.url())
    }

    /// The `jira.Site` of the configured account.
    pub fn site(&self) -> Value {
        json!({ "url": self.url(), "email": EMAIL, "token": TOKEN })
    }

    /// File an issue `key` in `status`, ranked and created after every one before it, and
    /// return its id.
    pub fn seed_issue(&self, key: &str, status: &str, summary: &str) -> String {
        let mut state = lock(&self.state);
        state.next_id += 1;
        let id = state.next_id;
        let order = state.issues.len() as u64;
        state.issues.push(Issue {
            id,
            key: key.to_string(),
            summary: summary.to_string(),
            description: Value::Null,
            status: status.to_string(),
            kind: "Task".to_string(),
            labels: Vec::new(),
            priority: Some("Medium".to_string()),
            assignee: None,
            parent: None,
            rank: order,
            created: now_ms() - 3_600_000 + order,
            comments: Vec::new(),
            attachments: Vec::new(),
        });
        id.to_string()
    }

    /// The issue `key_or_id` as it is now.
    pub fn issue(&self, key_or_id: &str) -> Issue {
        let state = lock(&self.state);
        find(&state.issues, key_or_id)
            .map(|at| state.issues[at].clone())
            .unwrap_or_else(|| panic!("no issue {key_or_id}"))
    }

    /// Change the issue `key_or_id` as a person would.
    pub fn edit(&self, key_or_id: &str, change: impl FnOnce(&mut Issue)) {
        let mut state = lock(&self.state);
        let at = find(&state.issues, key_or_id).unwrap_or_else(|| panic!("no issue {key_or_id}"));
        change(&mut state.issues[at]);
    }

    /// Post `text` on the issue as `author`, `age` ago, and return the comment's id.
    pub fn seed_comment(&self, key_or_id: &str, author: &str, text: &str, age: Duration) -> u64 {
        let mut state = lock(&self.state);
        let at = find(&state.issues, key_or_id).unwrap_or_else(|| panic!("no issue {key_or_id}"));
        let posted = now_ms() - age.as_millis() as u64;
        add_comment(&mut state, at, author, adf(text), posted)
    }

    /// Whether the site has Jira Software, and so a rank field.
    pub fn set_jira_software(&self, has: bool) {
        lock(&self.state).jira_software = has;
    }

    /// How many comments or search results one page holds at most.
    pub fn set_page_size(&self, size: usize) {
        lock(&self.state).page_size = size;
    }

    /// Have the search go on believing the issue `key` is in `status`, as Jira's index lags.
    pub fn lag_search(&self, key: &str, status: &str) {
        lock(&self.state)
            .lagging
            .insert(key.to_string(), status.to_string());
    }

    /// Give the workflow only `transitions`, each a name and a target status, out of `from`.
    pub fn set_transitions(&self, from: &str, transitions: &[(&str, &str)]) {
        let transitions = transitions
            .iter()
            .map(|(name, to)| (name.to_string(), to.to_string()))
            .collect();
        lock(&self.state)
            .workflow
            .insert(from.to_string(), transitions);
    }

    /// Fail the next `times` requests of `method` whose path contains `part`.
    pub fn fail(&self, method: &str, part: &str, failure: Failure, times: usize) {
        lock(&self.state)
            .failures
            .push((method.to_string(), part.to_string(), failure, times));
    }

    /// Answer `method` requests whose path contains `part` with `status` and `body`, none
    /// when it is `null`, as if they were Jira's own, so one the document does not hold is a
    /// fault.
    pub fn misanswer(&self, method: &str, part: &str, status: u16, body: Value) {
        lock(&self.state)
            .misanswers
            .push((method.to_string(), part.to_string(), status, body));
    }

    /// Answer the next request with `status` and `body` as they are, held to nothing: for a
    /// reply Atlassian records, which does not always keep to its own schema.
    pub fn replay_next(&self, status: u16, body: &str) {
        lock(&self.state).replay = Some((status, body.to_string()));
    }

    /// Do `what` beside the next comment posted on the issue `key`.
    pub fn beside_next_comment(&self, key: &str, what: Beside) {
        lock(&self.state).beside.push((key.to_string(), what));
    }

    /// Close every connection unanswered while `down`.
    pub fn set_down(&self, down: bool) {
        lock(&self.state).down = down;
    }

    /// What broke the OpenAPI document, or a rule of Jira's the document cannot say.
    pub fn faults(&self) -> Vec<String> {
        lock(&self.state).faults.clone()
    }

    /// Every request, in the order received.
    pub fn requests(&self) -> Vec<Seen> {
        lock(&self.state).requests.clone()
    }

    /// The requests of `method` whose path contains `part`.
    pub fn sent(&self, method: &str, part: &str) -> Vec<Seen> {
        let mut seen = self.requests();
        seen.retain(|seen| seen.method == method && seen.path.contains(part));
        seen
    }
}

fn find(issues: &[Issue], key_or_id: &str) -> Option<usize> {
    issues
        .iter()
        .position(|issue| issue.key == key_or_id || issue.id.to_string() == key_or_id)
}

fn add_comment(state: &mut State, at: usize, author: &str, body: Value, posted: u64) -> u64 {
    state.next_id += 1;
    let id = state.next_id;
    state.issues[at].comments.push(Comment {
        id,
        author: author.to_string(),
        body,
        created: posted,
        updated: posted,
    });
    id
}

/// A request as read off the socket.
struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// A reply: its status, its body, and the `Retry-After` it asks for.
struct Answer {
    status: u16,
    body: String,
    retry_after: Option<u64>,
}

impl Answer {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            retry_after: None,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            body: String::new(),
            retry_after: None,
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(status, json!({ "errorMessages": [message], "errors": {} }))
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                at += 1;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name), percent_decode(value))
        })
        .collect();
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
    }
    let length = headers
        .get("content-length")
        .and_then(|length| length.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    })
}

fn serve(mut stream: TcpStream, state: &Mutex<State>, document: &Value) {
    let Some(mut request) = read_request(&stream) else {
        return;
    };
    let mut cloud = None;
    if let Some(rest) = request.path.strip_prefix("/ex/jira/") {
        let at = rest.find('/').unwrap_or(rest.len());
        cloud = Some(rest[..at].to_string());
        request.path = rest[at..].to_string();
    }
    let answer = {
        let mut state = lock(state);
        if state.down {
            return;
        }
        let matching =
            |method: &str, part: &str| method == request.method && request.path.contains(part);
        let injected = state
            .failures
            .iter()
            .position(|(method, part, _, times)| matching(method, part) && *times > 0);
        state.requests.push(Seen {
            method: request.method.clone(),
            path: request.path.clone(),
            cloud,
            query: request.query.clone(),
            body: serde_json::from_slice(&request.body).unwrap_or(Value::Null),
            injected: injected.is_some(),
        });
        if let Some((status, body)) = state.replay.take() {
            Answer {
                status,
                body,
                retry_after: None,
            }
        } else if let Some(at) = injected {
            state.failures[at].3 -= 1;
            match state.failures[at].2 {
                Failure::Drop => return,
                Failure::Status(status, retry_after) => Answer {
                    retry_after,
                    ..Answer::error(status, "injected")
                },
            }
        } else {
            checked(&mut state, &request, document)
        }
    };
    let retry_after = answer
        .retry_after
        .map(|seconds| format!("Retry-After: {seconds}\r\n"))
        .unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {} Fake\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         {retry_after}Connection: close\r\n\r\n{}",
        answer.status,
        answer.body.len(),
        answer.body
    );
}

/// The reply to `request`, or a 400 and a recorded fault when the request or the reply is
/// not one the document holds.
fn checked(state: &mut State, request: &Request, document: &Value) -> Answer {
    let (answer, problem) = match operation(document, &request.method, &request.path) {
        None => (Answer::empty(404), Some("is no operation".to_string())),
        Some((template, operation)) => {
            let problem = request_problem(document, operation, request);
            let misanswer = state.misanswers.iter().find(|(method, part, ..)| {
                *method == request.method && request.path.contains(part.as_str())
            });
            let answer = match (&problem, misanswer) {
                (Some(_), _) => Answer::empty(400),
                (None, Some((_, _, status, Value::Null))) => Answer::empty(*status),
                (None, Some((_, _, status, body))) => Answer::json(*status, body.clone()),
                (None, None) => respond(state, template, request),
            };
            let problem = problem.or_else(|| reply_problem(document, operation, &answer));
            (answer, problem)
        }
    };
    match problem {
        None => answer,
        Some(problem) => {
            let fault = format!("{} {} {problem}", request.method, request.path);
            state.faults.push(fault.clone());
            Answer::error(400, &format!("fake: {fault}"))
        }
    }
}

/// The path template and the operation `method` and `path` name.
fn operation<'a>(document: &'a Value, method: &str, path: &str) -> Option<(&'a str, &'a Value)> {
    let method = method.to_ascii_lowercase();
    let segments: Vec<&str> = path.split('/').collect();
    document["paths"]
        .as_object()?
        .iter()
        .filter(|(template, _)| {
            let parts: Vec<&str> = template.split('/').collect();
            parts.len() == segments.len()
                && parts.iter().zip(&segments).all(|(part, segment)| {
                    part == segment || (part.starts_with('{') && !segment.is_empty())
                })
        })
        .find_map(|(template, operations)| Some((template.as_str(), operations.get(&method)?)))
}

/// What of `request` the document does not hold.
fn request_problem(document: &Value, operation: &Value, request: &Request) -> Option<String> {
    let parameters = operation["parameters"].as_array();
    for (name, _) in &request.query {
        let listed = parameters
            .into_iter()
            .flatten()
            .any(|p| p["in"] == "query" && p["name"] == name.as_str());
        if !listed {
            return Some(format!("sends the unlisted query parameter `{name}`"));
        }
    }
    let content = &operation["requestBody"]["content"];
    if request.body.is_empty() {
        return content.is_object().then(|| "sends no body".to_string());
    }
    let sent = request
        .headers
        .get("content-type")
        .map_or("", |kind| kind.split(';').next().unwrap_or_default());
    let Some(media) = content.get(sent) else {
        return Some(format!("sends an unlisted body of type `{sent}`"));
    };
    if sent != "application/json" {
        return None;
    }
    let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
        return Some("sends a body that is not JSON".to_string());
    };
    unlisted_field(document, &media["schema"], &body)
        .map(|field| format!("sends the unlisted body field `{field}`"))
}

/// What of `answer` the document does not hold.
fn reply_problem(document: &Value, operation: &Value, answer: &Answer) -> Option<String> {
    let status = answer.status.to_string();
    let Some(response) = operation["responses"].get(&status) else {
        return Some(format!("was answered an unlisted {status}"));
    };
    if answer.body.is_empty() {
        return None;
    }
    let body: Value = serde_json::from_str(&answer.body).expect("the fake's replies are JSON");
    let schema = &response["content"]["application/json"]["schema"];
    unlisted_field(document, schema, &body)
        .map(|field| format!("was answered the unlisted body field `{field}`"))
}

/// The first field of `value` that `schema` does not list.
fn unlisted_field(document: &Value, schema: &Value, value: &Value) -> Option<String> {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.trim_start_matches("#/components/schemas/");
        return unlisted_field(document, &document["components"]["schemas"][name], value);
    }
    if let Some([only]) = schema["allOf"].as_array().map(Vec::as_slice) {
        return unlisted_field(document, only, value);
    }
    match value {
        Value::Array(items) => items
            .iter()
            .find_map(|item| unlisted_field(document, &schema["items"], item)),
        Value::Object(fields) => {
            let listed = schema["properties"].as_object()?;
            fields
                .iter()
                .find_map(|(name, field)| match listed.get(name) {
                    None => Some(name.clone()),
                    Some(of) => {
                        unlisted_field(document, of, field).map(|inner| format!("{name}.{inner}"))
                    }
                })
        }
        _ => None,
    }
}

fn param<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .query
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

/// The quoted strings of a JQL list, and what follows its `)`.
fn jql_list(text: &str) -> Option<(Vec<String>, &str)> {
    let mut items = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.strip_prefix('"')?;
        let mut item = String::new();
        let mut chars = rest.char_indices();
        let end = loop {
            match chars.next()? {
                (_, '\\') => item.push(chars.next()?.1),
                (at, '"') => break at,
                (_, c) => item.push(c),
            }
        };
        items.push(item);
        rest = &rest[end + 1..];
        match rest.strip_prefix(", ") {
            Some(more) => rest = more,
            None => return Some((items, rest.strip_prefix(')')?)),
        }
    }
}

/// The issues the plugin's JQL finds, in its order, or `None` for any other JQL.
fn search<'a>(state: &'a State, jql: &str) -> Option<Vec<&'a Issue>> {
    let (projects, rest) = jql_list(jql.strip_prefix("project in (")?)?;
    let (statuses, order) = jql_list(rest.strip_prefix(" AND status in (")?)?;
    let by_rank = format!(" ORDER BY cf[{RANK_FIELD}] ASC");
    let among = |names: &[String], name: &str| {
        names
            .iter()
            .any(|n| n.to_lowercase() == name.to_lowercase())
    };
    let mut found: Vec<&Issue> = state
        .issues
        .iter()
        .filter(|issue| {
            let status = state.lagging.get(&issue.key).unwrap_or(&issue.status);
            among(&projects, issue.project()) && among(&statuses, status)
        })
        .collect();
    if order == by_rank && state.jira_software {
        found.sort_by_key(|issue| issue.rank);
    } else if order == " ORDER BY created ASC" {
        found.sort_by_key(|issue| issue.created);
    } else {
        return None;
    }
    Some(found)
}

fn user(account: &str) -> Value {
    let name = match account {
        ACCOUNT => "afkd bot",
        ADA => "Ada Lovelace",
        other => other,
    };
    json!({ "accountId": account, "displayName": name, "active": true })
}

fn comment_json(comment: &Comment) -> Value {
    json!({
        "id": comment.id.to_string(),
        "author": user(&comment.author),
        "body": comment.body,
        "created": jira_time(comment.created),
        "updated": jira_time(comment.updated),
    })
}

fn status_json(status: &str) -> Value {
    let at = STATUSES.iter().position(|s| *s == status).unwrap_or(9);
    json!({ "id": (at + 1).to_string(), "name": status })
}

/// The fields of `issue` that `wanted`, a comma-separated list, names.
fn issue_json(state: &State, issue: &Issue, wanted: &str) -> Value {
    let attachments: Vec<Value> = issue
        .attachments
        .iter()
        .enumerate()
        .map(|(at, (name, bytes))| {
            json!({ "id": at.to_string(), "filename": name, "size": bytes.len() })
        })
        .collect();
    let parent = issue.parent.as_ref().and_then(|key| {
        let parent = &state.issues[find(&state.issues, key)?];
        Some(json!({ "id": parent.id.to_string(), "key": parent.key }))
    });
    let mut all = json!({
        "summary": issue.summary,
        "description": issue.description,
        "status": status_json(&issue.status),
        "project": { "id": "1", "key": issue.project(), "name": format!("{} project", issue.project()) },
        "issuetype": { "id": "2", "name": issue.kind },
        "labels": issue.labels,
        "priority": issue.priority.as_ref().map(|name| json!({ "name": name })),
        "assignee": issue.assignee.as_deref().map(user),
        "attachment": attachments,
    });
    if let Some(parent) = parent {
        all["parent"] = parent;
    }
    let wanted: Vec<&str> = wanted.split(',').collect();
    let fields: serde_json::Map<String, Value> = all
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| wanted.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    json!({ "id": issue.id.to_string(), "key": issue.key, "fields": fields })
}

fn authorized(request: &Request) -> bool {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let pair = format!("{EMAIL}:{TOKEN}");
    let mut encoded = String::new();
    for chunk in pair.as_bytes().chunks(3) {
        let mut word = [0; 3];
        word[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from(word[0]) << 16 | u32::from(word[1]) << 8 | u32::from(word[2]);
        for at in 0..4 {
            if at <= chunk.len() {
                encoded.push(char::from(TABLE[(bits >> (18 - 6 * at) & 63) as usize]));
            } else {
                encoded.push('=');
            }
        }
    }
    request.headers.get("authorization") == Some(&format!("Basic {encoded}"))
}

/// The name and bytes of the one file a multipart upload holds under `file`.
fn uploaded(request: &Request) -> Option<(String, Vec<u8>)> {
    let boundary = request
        .headers
        .get("content-type")?
        .split_once("boundary=")?
        .1;
    let head_end = request.body.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&request.body[..head_end]).ok()?;
    let head = head.strip_prefix(&format!("--{boundary}\r\n"))?;
    let name = head
        .split_once("name=\"file\"; filename=\"")?
        .1
        .split_once('"')?
        .0;
    let tail = format!("\r\n--{boundary}--\r\n");
    let bytes = request.body[head_end + 4..].strip_suffix(tail.as_bytes())?;
    Some((name.to_string(), bytes.to_vec()))
}

/// Jira's reply to a request the document holds, for the operation at `template`.
fn respond(state: &mut State, template: &str, request: &Request) -> Answer {
    if !authorized(request) {
        return Answer::error(401, "Client must be authenticated to access this resource.");
    }
    // After `/rest/api/3/issue`: the issue, then what of it.
    let segments: Vec<&str> = request.path.split('/').skip(5).collect();
    let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let method = request.method.as_str();
    match template {
        "/rest/api/3/myself" => return Answer::json(200, user(ACCOUNT)),
        "/rest/api/3/serverInfo" => {
            return Answer::json(200, json!({ "baseUrl": BASE_URL }));
        }
        "/rest/api/3/field" => {
            let mut fields = vec![json!({
                "id": "summary", "name": "Summary", "custom": false,
                "schema": { "type": "string", "system": "summary" },
            })];
            if state.jira_software {
                fields.push(json!({
                    "id": format!("customfield_{RANK_FIELD}"), "name": "Rank", "custom": true,
                    "schema": {
                        "type": "any", "customId": RANK_FIELD,
                        "custom": "com.pyxis.greenhopper.jira:gh-lexo-rank",
                    },
                }));
            }
            return Answer::json(200, Value::Array(fields));
        }
        "/rest/api/3/search/jql" => {
            let jql = param(request, "jql").unwrap_or_default();
            let Some(found) = search(state, jql) else {
                return Answer::error(400, &format!("Error in the JQL Query: {jql}"));
            };
            let from: usize = param(request, "nextPageToken")
                .and_then(|token| token.strip_prefix("from-")?.parse().ok())
                .unwrap_or(0);
            let most = param(request, "maxResults")
                .and_then(|most| most.parse().ok())
                .unwrap_or(50)
                .min(state.page_size);
            let wanted = param(request, "fields").unwrap_or_default();
            let issues: Vec<Value> = found
                .iter()
                .skip(from)
                .take(most)
                .map(|issue| issue_json(state, issue, wanted))
                .collect();
            let next = from + issues.len();
            let mut reply = json!({ "issues": issues, "isLast": next >= found.len() });
            if next < found.len() {
                reply["nextPageToken"] = json!(format!("from-{next}"));
            }
            return Answer::json(200, reply);
        }
        _ => {}
    }
    let missing = || {
        Answer::error(
            404,
            "Issue does not exist or you do not have permission to see it.",
        )
    };
    let Some(at) = segments.first().and_then(|id| find(&state.issues, id)) else {
        return missing();
    };
    let comment = segments.get(2).and_then(|id| {
        state.issues[at]
            .comments
            .iter()
            .position(|c| c.id.to_string() == *id)
    });
    match (method, segments.get(1).copied()) {
        ("GET", None) => {
            let wanted = param(request, "fields").unwrap_or_default();
            Answer::json(200, issue_json(state, &state.issues[at], wanted))
        }
        ("GET", Some("comment")) => {
            let comments = &state.issues[at].comments;
            let from = param(request, "startAt")
                .and_then(|from| from.parse().ok())
                .unwrap_or(0);
            let most = param(request, "maxResults")
                .and_then(|most| most.parse().ok())
                .unwrap_or(100)
                .min(state.page_size);
            let mut ordered: Vec<&Comment> = comments.iter().collect();
            ordered.sort_by_key(|c| (c.created, c.id));
            let page: Vec<Value> = ordered
                .into_iter()
                .skip(from)
                .take(most)
                .map(comment_json)
                .collect();
            Answer::json(
                200,
                json!({ "comments": page, "startAt": from, "maxResults": most,
                        "total": comments.len() }),
            )
        }
        ("POST", Some("comment")) => {
            let key = state.issues[at].key.clone();
            let posted = now_ms();
            while let Some(next) = state.beside.iter().position(|(k, _)| *k == key) {
                match state.beside.remove(next).1 {
                    Beside::Claim(text) => {
                        add_comment(state, at, ADA, adf(&text), posted - 1000);
                    }
                    Beside::Move(status) => state.issues[at].status = status,
                }
            }
            add_comment(state, at, ACCOUNT, body["body"].clone(), posted);
            let added = state.issues[at].comments.last().map(comment_json);
            Answer::json(201, added.unwrap_or_default())
        }
        ("PUT", Some("comment")) => match comment {
            Some(c) => {
                let edited = &mut state.issues[at].comments[c];
                edited.body = body["body"].clone();
                edited.updated = now_ms();
                Answer::json(200, comment_json(edited))
            }
            None => Answer::error(404, "Comment does not exist."),
        },
        ("DELETE", Some("comment")) => match comment {
            Some(c) => {
                state.issues[at].comments.remove(c);
                Answer::empty(204)
            }
            None => Answer::error(404, "Comment does not exist."),
        },
        ("GET" | "POST", Some("transitions")) => {
            let from = state.issues[at].status.clone();
            let transitions = state.workflow.get(&from).cloned().unwrap_or_else(|| {
                STATUSES
                    .iter()
                    .filter(|to| **to != from)
                    .map(|to| (format!("Move to {to}"), to.to_string()))
                    .collect()
            });
            // A transition's id is its place in the list, so it holds only from `from`.
            let ids = (11..).step_by(10).map(|id: u32| id.to_string());
            if method == "GET" {
                let listed: Vec<Value> = ids
                    .zip(&transitions)
                    .map(
                        |(id, (name, to))| json!({ "id": id, "name": name, "to": status_json(to) }),
                    )
                    .collect();
                return Answer::json(200, json!({ "transitions": listed }));
            }
            let chosen = body["transition"]["id"].as_str().unwrap_or_default();
            match ids.zip(&transitions).find(|(id, _)| id == chosen) {
                Some((_, (_, to))) => {
                    state.issues[at].status = to.clone();
                    Answer::empty(204)
                }
                None => Answer::error(400, "Transition is not valid for this issue."),
            }
        }
        ("POST", Some("attachments")) => {
            let no_check = request.headers.get("x-atlassian-token").map(String::as_str);
            if no_check != Some("no-check") {
                return Answer::error(403, "XSRF check failed");
            }
            let Some((name, bytes)) = uploaded(request) else {
                state
                    .faults
                    .push("an upload holds no one `file` part".to_string());
                return Answer::error(404, "no file");
            };
            let added = json!([{ "id": "1", "filename": name, "size": bytes.len() }]);
            state.issues[at].attachments.push((name, bytes));
            Answer::json(200, added)
        }
        _ => missing(),
    }
}
