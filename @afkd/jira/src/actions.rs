//! The actions a slot calls on a claimed issue: comment on it, move it and attach a file.
//!
//! An action reaches Jira through the `jira.Site` it is passed and takes the issue by the
//! id in its claim key, so a child afkd starts for one call does as much as the armed one.
//! A key names its site by the whole url, and one of another site is refused.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::claim::ClaimKey;
use crate::client::{Client, Transition};
use crate::common::Diag;
use crate::error::JiraError;
use crate::site::Site;

/// The largest file an upload holds in memory.
const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// Each action as the manifest declares it: its name and, in order, each parameter's name
/// and type. What `manifest.rs`'s test holds `afkd-plugin.toml` to.
#[cfg(test)]
pub(crate) const ACTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "create_comment",
        &[("site", "Site"), ("issue", "Issue"), ("body", "str")],
    ),
    (
        "move_issue",
        &[("site", "Site"), ("issue", "Issue"), ("status", "str")],
    ),
    (
        "create_attachment",
        &[("site", "Site"), ("issue", "Issue"), ("file", "str")],
    ),
];

/// An action the manifest declares.
#[derive(Debug, Clone, Copy)]
enum Action {
    Comment,
    Move,
    Attach,
}

impl Action {
    /// The action named `name`, if the manifest declares one.
    fn named(name: &str) -> Option<Self> {
        [Self::Comment, Self::Move, Self::Attach]
            .into_iter()
            .find(|action| action.name() == name)
    }

    /// The name a slot calls it by.
    fn name(self) -> &'static str {
        match self {
            Self::Comment => "create_comment",
            Self::Move => "move_issue",
            Self::Attach => "create_attachment",
        }
    }

    /// The name of its own parameter, the one after `site` and `issue`.
    fn param(self) -> &'static str {
        match self {
            Self::Comment => "body",
            Self::Move => "status",
            Self::Attach => "file",
        }
    }
}

/// The reply to the action `action` with `args`, every request done by `deadline`, or
/// `None` for an action the manifest does not declare. A refusal is `{"ok":false}` with its
/// sentence, which is diagnosed too.
pub(crate) fn answer(
    action: &str,
    args: &Map<String, Value>,
    deadline: Instant,
    diag: &dyn Diag,
) -> Option<String> {
    let action = Action::named(action)?;
    Some(match act(action, args, deadline) {
        Ok(done) => {
            diag.narrate(&format!("[jira] {done}"));
            json!({ "ok": true }).to_string()
        }
        Err(error) => {
            diag.err(&error);
            json!({ "ok": false, "error": error }).to_string()
        }
    })
}

/// Do `action` and say what was done.
fn act(action: Action, args: &Map<String, Value>, deadline: Instant) -> Result<String, String> {
    let (call, param) = (action.name(), action.param());
    let site = Site::from_arg(call, args.get("site"))?;
    let (id, key) = handle(args.get("issue"))
        .ok_or_else(|| format!("{call}: parameter issue must be a jira.Issue"))?;
    if key.site != site.url() {
        return Err(format!(
            "{call}: issue is {id} of {}, and the jira.Site reaches {}",
            key.site,
            site.url()
        ));
    }
    let text = args
        .get(param)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("{call}: parameter {param} must be a non-empty str"))?;
    let client = Client::new(&site);
    client.set_deadline(Some(deadline));
    let jira = |error: JiraError| format!("{call}: {error}");
    match action {
        Action::Comment => {
            client.add_comment(key.issue, text).map_err(jira)?;
            Ok(format!("commented on {id}"))
        }
        Action::Move => {
            let same = |other: &str| other.to_lowercase() == text.to_lowercase();
            let issue = client.issue(key.issue).map_err(jira)?;
            if same(&issue.status) {
                return Ok(format!("{id} is in {} already", issue.status));
            }
            let transitions = client.transitions(key.issue).map_err(jira)?;
            let Some(transition) = transitions.iter().find(|t| same(&t.to)) else {
                return Err(format!(
                    "{call}: no transition leads from {} to {text}; {id} can move to {}",
                    issue.status,
                    reachable(&transitions)
                ));
            };
            client.transition(key.issue, &transition.id).map_err(jira)?;
            Ok(format!("moved {id} to {}", transition.to))
        }
        Action::Attach => {
            let (name, bytes) = read_file(call, text)?;
            client.attach(key.issue, &name, &bytes).map_err(jira)?;
            Ok(format!("attached {name} to {id}"))
        }
    }
}

/// The statuses `transitions` lead to, each once, in Jira's order, or `nowhere`.
fn reachable(transitions: &[Transition]) -> String {
    let mut statuses: Vec<&str> = Vec::new();
    for transition in transitions {
        if !statuses.contains(&transition.to.as_str()) {
            statuses.push(&transition.to);
        }
    }
    if statuses.is_empty() {
        "nowhere".to_string()
    } else {
        statuses.join(", ")
    }
}

/// The `id` and claim key of the `jira.Issue` handle `issue`.
fn handle(issue: Option<&Value>) -> Option<(&str, ClaimKey)> {
    let issue = issue?.as_object()?;
    let key = ClaimKey::parse(issue.get("key")?.as_str()?)?;
    Some((issue.get("id")?.as_str()?, key))
}

/// The name and bytes of the file at `path`, or the sentence that refuses it: a relative
/// path, one with no regular file, one that cannot be read, or one over
/// [`MAX_FILE_BYTES`].
fn read_file(action: &str, path: &str) -> Result<(String, Vec<u8>), String> {
    let at = Path::new(path);
    if !at.is_absolute() {
        return Err(format!("{action}: file must be absolute, not {path:?}"));
    }
    let Some(name) = at.file_name() else {
        return Err(format!("{action}: {path} names no file"));
    };
    let cannot = |e: std::io::Error| format!("{action}: cannot read {path}: {e}");
    // Ask before opening: opening a pipe would block until someone writes to it.
    if !std::fs::metadata(at).map_err(cannot)?.is_file() {
        return Err(format!("{action}: {path} is not a regular file"));
    }
    // Read one byte past the cap rather than trust the size the metadata gave.
    let mut bytes = Vec::new();
    File::open(at)
        .map_err(cannot)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!(
            "{action}: {path} is over the {} MiB a file may hold",
            MAX_FILE_BYTES / (1024 * 1024)
        ));
    }
    Ok((name.to_string_lossy().into_owned(), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::CaptureDiag;
    use std::time::Duration;

    fn refused(action: &str, args: Value) -> String {
        let diag = CaptureDiag::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        let args = args.as_object().unwrap().clone();
        let reply = answer(action, &args, deadline, &diag).unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(diag.errs(), [reply["error"].as_str().unwrap()]);
        diag.errs().remove(0)
    }

    /// What is wrong with a call is refused before anything is sent: the listener named
    /// takes no connection.
    #[test]
    fn a_call_that_cannot_be_made_is_refused_with_a_sentence() {
        let site = |url: &str| json!({ "url": url, "email": "a@b", "token": "t" });
        let issue = json!({ "id": "OPS-1", "key": "jira:http://127.0.0.1:9/10001#10007" });
        let args = |url: &str, issue: &Value, body: Value| json!({ "site": site(url), "issue": issue, "body": body });
        let here = "http://127.0.0.1:9";
        assert_eq!(
            refused(
                "create_comment",
                args(here, &json!({ "id": "OPS-1" }), json!("x"))
            ),
            "create_comment: parameter issue must be a jira.Issue"
        );
        assert_eq!(
            refused("create_comment", args(here, &issue, json!("  "))),
            "create_comment: parameter body must be a non-empty str"
        );
        assert_eq!(
            refused(
                "create_comment",
                args("http://127.0.0.1:10", &issue, json!("x"))
            ),
            "create_comment: issue is OPS-1 of http://127.0.0.1:9, and the jira.Site reaches \
             http://127.0.0.1:10"
        );
        let attach = |file: &str| json!({ "site": site(here), "issue": issue, "file": file });
        assert_eq!(
            refused("create_attachment", attach("log.txt")),
            "create_attachment: file must be absolute, not \"log.txt\""
        );
        assert_eq!(
            refused("create_attachment", attach("/")),
            "create_attachment: / names no file"
        );
        assert_eq!(
            refused("create_attachment", attach("/dev/null")),
            "create_attachment: /dev/null is not a regular file"
        );
        assert!(refused("create_attachment", attach("/no/such/file"))
            .starts_with("create_attachment: cannot read /no/such/file: "));
        let diag = CaptureDiag::default();
        assert_eq!(
            answer("delete_issue", &Map::new(), Instant::now(), &diag),
            None
        );
    }
}
