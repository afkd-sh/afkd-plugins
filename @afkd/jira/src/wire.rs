//! The plugin wire, as this plugin speaks it: the requests afkd sends, the unit and the
//! comments written back, and the budget every reply line lives under.
//!
//! The protocol is afkd's (`docs/plugins.md`, "The trigger protocol"): one newline-delimited
//! JSON request at a time on stdin, one reply line each on stdout. Nothing here is
//! `deny_unknown_fields`, because the wire is additive within a `proto`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::TASK_FILE;

/// The plugin protocol version this plugin speaks.
pub(crate) const PROTO: u32 = 2;

/// The longest reply line afkd reads, before its newline: afkd caps a line at 64 KiB
/// including the `\n`.
pub(crate) const MAX_REPLY: usize = 64 * 1024 - 1;

/// One request, internally tagged on `call`.
#[derive(Debug, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Sent once, when the service arms. `owner` is this afkd process's claim owner, empty
    /// when an older afkd leaves it out so that the refusal names it. `state_dir` is the
    /// plugin's own directory, `None` from an afkd that sends none.
    Hello {
        proto: u32,
        kind: String,
        settings: Value,
        #[serde(default)]
        owner: String,
        #[serde(default)]
        state_dir: Option<String>,
    },
    /// Sent once a beat.
    Poll,
    /// Sent after a unit's run ends.
    Finish { key: String },
    /// A leftover claim: a journal key, a `held` finish's, or a unit handed back by a stop.
    Release { key: String },
    /// A live claim's periodic renewal, counting from 1.
    Renew { key: String, renewal: u64 },
    /// The mid-run watch's read of a unit's comments.
    Comments { key: String },
    /// One action a slot calls, by its own name, with the arguments afkd bound to its
    /// parameters. A child afkd starts for this one call gets no `hello`, so the call
    /// carries the `proto` a `hello` would have.
    Call {
        action: String,
        #[serde(default)]
        args: Map<String, Value>,
        #[serde(default)]
        proto: Option<u32>,
    },
    /// A call from a later afkd.
    #[serde(other)]
    Unknown,
}

/// One work item handed over in a `poll` reply.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireUnit {
    pub(crate) id: String,
    pub(crate) key: String,
    /// The claimed issue's handle fields, every one the manifest's `Issue` declares.
    pub(crate) fields: IssueFields,
    pub(crate) thread: String,
    /// The comments there when the unit was claimed, by id.
    pub(crate) seen: Vec<String>,
    /// The account afkd writes as.
    #[serde(rename = "self")]
    pub(crate) me: String,
    pub(crate) env: Map<String, Value>,
    /// The values every slot of the kind is passed beside the run and the issue, by name.
    pub(crate) args: Map<String, Value>,
    pub(crate) files: Vec<WireFile>,
}

/// The fields of a `jira.Issue` handle, in the manifest's order. Each is always sent: one
/// that holds nothing is `null`, and a list with nothing in it is empty.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct IssueFields {
    /// Its project's key.
    pub(crate) project: String,
    pub(crate) title: String,
    /// The address a person opens it at.
    pub(crate) url: String,
    /// Its description as text, `""` when it has none.
    pub(crate) description: String,
    /// The name of the status it sits in.
    pub(crate) status: String,
    /// The name of its issue type.
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) labels: Vec<String>,
    pub(crate) priority: Option<String>,
    /// Its assignee's display name.
    pub(crate) assignee: Option<String>,
    /// Its parent's key.
    pub(crate) parent: Option<String>,
}

/// One file of the attempt's task folder, as data: afkd writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireFile {
    /// Where it lands.
    pub(crate) path: String,
    #[serde(flatten)]
    pub(crate) source: FileSource,
}

/// Where afkd gets a file's bytes: the text the reply carries, or a file on this machine it
/// copies in byte for byte on each attempt.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FileSource {
    /// Inline text.
    Text(String),
    /// The absolute path of a file to copy.
    From(String),
}

/// `unit` with its `task/README.md` entry a file afkd copies from the absolute path `path`,
/// in place of the text it carried.
pub(crate) fn with_brief_from(unit: &WireUnit, path: &str) -> WireUnit {
    let mut unit = unit.clone();
    for file in &mut unit.files {
        if file.path == TASK_FILE {
            file.source = FileSource::From(path.to_string());
        }
    }
    unit
}

/// One comment in a `comments` reply.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireComment {
    pub(crate) id: String,
    pub(crate) author: String,
    pub(crate) author_name: String,
    pub(crate) body: String,
    pub(crate) at: String,
}

/// The `poll` reply that hands `unit` over, serialized.
fn fire_line(unit: &WireUnit) -> String {
    serde_json::json!({ "fire": true, "unit": unit }).to_string()
}

/// The `comments` reply over `comments`, serialized.
fn comments_line(comments: &[WireComment]) -> String {
    serde_json::json!({ "comments": comments }).to_string()
}

/// A `poll` reply [`fit_poll`] made fit: the line, and what it cut.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fitted {
    pub(crate) line: String,
    /// Whether the handle's `description` field was cut.
    pub(crate) description_cut: bool,
    /// Whether the `task/README.md` brief was cut.
    pub(crate) brief_cut: bool,
}

/// `text`'s first `n` bytes and a trailer saying that `what` was cut there, of how many
/// bytes, and whether `task/README.md` holds it `whole`.
fn cut_text(text: &str, n: usize, what: &str, whole: bool) -> String {
    let rest = if whole {
        "task/README.md holds it whole"
    } else {
        "the rest is not in the task folder"
    };
    format!(
        "{}\n\n[afkd-jira: this {what} was cut at {n} of {} bytes to fit afkd's 64 KiB plugin \
         line; {rest}]",
        &text[..n],
        text.len()
    )
}

/// The longest prefix of `text`, in bytes and at a char boundary, whose `line` is no longer
/// than [`MAX_REPLY`], or `None` when not even the empty prefix's is. The line only grows
/// with the prefix, so this is a binary search.
fn longest_fitting(text: &str, line: impl Fn(usize) -> String) -> Option<usize> {
    if line(0).len() > MAX_REPLY {
        return None;
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let fitting = boundaries.partition_point(|n| line(*n).len() <= MAX_REPLY);
    boundaries.get(fitting.saturating_sub(1)).copied()
}

/// Fit a `poll` reply under [`MAX_REPLY`]: the handle's `description` field is cut first,
/// the brief whole beside it if it can be, and only then the brief too. `None` when not even
/// the trailers alone fit, which only a unit whose other fields overflow can reach. A brief
/// that is a `from` file is never cut.
pub(crate) fn fit_poll(unit: &WireUnit) -> Option<Fitted> {
    let line = fire_line(unit);
    if line.len() <= MAX_REPLY {
        return Some(Fitted {
            line,
            description_cut: false,
            brief_cut: false,
        });
    }
    let description = &unit.fields.description;
    let with_description = |n: usize, whole: bool| {
        let mut cut = unit.clone();
        cut.fields.description = cut_text(description, n, "description", whole);
        cut
    };
    let mut unit = unit.clone();
    let mut description_cut = false;
    if !description.is_empty() {
        if let Some(n) = longest_fitting(description, |n| fire_line(&with_description(n, true))) {
            return Some(Fitted {
                line: fire_line(&with_description(n, true)),
                description_cut: true,
                brief_cut: false,
            });
        }
        // Not even the trailer alone fits beside the brief: keep the shorter of the two, and
        // cut the brief.
        let bare = with_description(0, false);
        if bare.fields.description.len() < description.len() {
            unit = bare;
            description_cut = true;
        }
    }
    let brief = unit.files.iter().position(|f| f.path == TASK_FILE)?;
    let FileSource::Text(text) = &unit.files[brief].source else {
        return None;
    };
    let with_brief = |n: usize| {
        let mut cut = unit.clone();
        cut.files[brief].source = FileSource::Text(cut_text(text, n, "brief", false));
        fire_line(&cut)
    };
    let n = longest_fitting(text, with_brief)?;
    Some(Fitted {
        line: with_brief(n),
        description_cut,
        brief_cut: true,
    })
}

/// Fit a `comments` reply under [`MAX_REPLY`] by keeping the **newest** comments that fit,
/// oldest-first as `comments` is ordered. Returns the line and how many of the oldest were
/// left out.
pub(crate) fn fit_comments(comments: &[WireComment]) -> (String, usize) {
    // Compact JSON serializes an array element as it serializes alone, so the length adds up.
    let mut length = comments_line(&[]).len();
    let mut kept = 0;
    for comment in comments.iter().rev() {
        let size = serde_json::to_string(comment).map_or(usize::MAX, |s| s.len());
        let step = size.saturating_add(usize::from(kept > 0));
        if length.saturating_add(step) > MAX_REPLY {
            break;
        }
        length += step;
        kept += 1;
    }
    let dropped = comments.len() - kept;
    (comments_line(&comments[dropped..]), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unit(description: &str, brief: &str) -> WireUnit {
        WireUnit {
            id: "OPS-7".into(),
            key: "jira:https://acme.atlassian.net/10001#10007".into(),
            fields: IssueFields {
                project: "OPS".into(),
                title: "修复 the retry storm 🚨".into(),
                url: "https://acme.atlassian.net/browse/OPS-7".into(),
                description: description.into(),
                status: "To Do".into(),
                kind: "Task".into(),
                labels: vec![],
                priority: None,
                assignee: None,
                parent: None,
            },
            thread: "10001".into(),
            seen: vec![],
            me: "712020:afkd".into(),
            env: Map::new(),
            args: Map::new(),
            files: vec![WireFile {
                path: TASK_FILE.into(),
                source: FileSource::Text(brief.into()),
            }],
        }
    }

    /// Every request this plugin answers decodes, an extra field ignored, and a call this
    /// plugin does not know is `Unknown`.
    #[test]
    fn afkd_requests_decode() {
        let read = |line: &str| serde_json::from_str::<Request>(line).unwrap();
        assert!(matches!(
            read(r#"{"call":"hello","proto":2,"kind":"issue","service":"a::b","roster":[],
                     "owner":"afkd-1","settings":{},"state_dir":"/s","later":1}"#),
            Request::Hello { proto: 2, kind, owner, state_dir: Some(dir), .. }
                if kind == "issue" && owner == "afkd-1" && dir == "/s"
        ));
        assert!(matches!(
            read(r#"{"call":"hello","proto":2,"kind":"issue","settings":{}}"#),
            Request::Hello { owner, state_dir: None, .. } if owner.is_empty()
        ));
        assert!(matches!(read(r#"{"call":"poll"}"#), Request::Poll));
        assert!(matches!(
            read(r#"{"call":"finish","id":"OPS-7","key":"k","outcome":"park","facts":{}}"#),
            Request::Finish { key } if key == "k"
        ));
        assert!(matches!(
            read(r#"{"call":"release","key":"k","handed_back":true}"#),
            Request::Release { key } if key == "k"
        ));
        assert!(matches!(
            read(r#"{"call":"renew","key":"k","renewal":3}"#),
            Request::Renew { key, renewal: 3 } if key == "k"
        ));
        assert!(matches!(
            read(r#"{"call":"comments","key":"k"}"#),
            Request::Comments { key } if key == "k"
        ));
        let once = read(
            r#"{"call":"call","proto":2,"action":"move_issue","args":{"status":"完了"},
                "state_dir":"/s"}"#,
        );
        assert!(matches!(
            once,
            Request::Call { action, args, proto: Some(2) }
                if action == "move_issue" && args["status"] == "完了"
        ));
        assert!(matches!(
            read(r#"{"call":"call","action":"x"}"#),
            Request::Call { args, proto: None, .. } if args.is_empty()
        ));
        assert!(matches!(
            read(r#"{"call":"classify","key":"k","scratch":"/t","outcome":"failed"}"#),
            Request::Unknown
        ));
    }

    /// The handle's fields are all sent, `type` under its own name.
    #[test]
    fn every_issue_field_is_sent() {
        let fields = serde_json::to_value(unit("", "").fields).unwrap();
        assert_eq!(
            fields,
            json!({ "project": "OPS", "title": "修复 the retry storm 🚨",
                    "url": "https://acme.atlassian.net/browse/OPS-7", "description": "",
                    "status": "To Do", "type": "Task", "labels": [], "priority": null,
                    "assignee": null, "parent": null })
        );
    }

    #[test]
    fn a_reply_that_fits_is_left_alone() {
        let unit = unit("short", "brief");
        assert_eq!(
            fit_poll(&unit),
            Some(Fitted {
                line: fire_line(&unit),
                description_cut: false,
                brief_cut: false,
            })
        );
    }

    /// A description that overflows the line beside the brief is cut in the field first, the
    /// brief kept whole when that is enough, else both are cut at a char boundary.
    #[test]
    fn an_oversized_unit_is_cut_to_the_line() {
        let line = "看起来不对 🚨 — the retry path resets on every 401.\n";
        for (size, brief_cut) in [(40_000, false), (104_000, true)] {
            let description = line.repeat(size / line.len() + 1);
            let brief = format!("title\n\n{description}");
            let fitted = fit_poll(&unit(&description, &brief)).unwrap();
            assert!(fitted.description_cut, "{size}");
            assert_eq!(fitted.brief_cut, brief_cut, "{size}");
            assert!(fitted.line.len() <= MAX_REPLY, "{size}");
            let reply: Value = serde_json::from_str(&fitted.line).unwrap();
            let field = reply["unit"]["fields"]["description"].as_str().unwrap();
            assert!(field.contains("[afkd-jira: this description was cut at"));
            let text = reply["unit"]["files"][0]["text"].as_str().unwrap();
            if brief_cut {
                assert!(text.contains("the rest is not in the task folder"));
                assert!(fitted.line.len() > MAX_REPLY - 8, "budget is used");
            } else {
                assert_eq!(text, brief);
                assert!(field.ends_with("task/README.md holds it whole]"));
            }
        }
    }

    /// A brief handed over as a file leaves the line, so only the description is cut, and
    /// says the brief holds it whole.
    #[test]
    fn a_brief_from_a_file_is_not_cut() {
        let long = "看起来不对 🚨\n".repeat(8_000);
        let from = with_brief_from(&unit(&long, &long), "/state/task-files/k/README.md");
        let fitted = fit_poll(&from).unwrap();
        assert!(fitted.description_cut && !fitted.brief_cut);
        let reply: Value = serde_json::from_str(&fitted.line).unwrap();
        assert_eq!(
            reply["unit"]["files"],
            json!([{ "path": "task/README.md", "from": "/state/task-files/k/README.md" }])
        );
        let field = reply["unit"]["fields"]["description"].as_str().unwrap();
        assert!(field.ends_with("task/README.md holds it whole]"));
    }

    /// A unit whose other fields overflow the line cannot be handed over at all.
    #[test]
    fn a_unit_over_the_line_without_its_brief_does_not_fit() {
        let mut unit = unit("", "short");
        unit.seen = (0..20_000).map(|i| i.to_string()).collect();
        assert_eq!(fit_poll(&unit), None);
    }

    #[test]
    fn a_comments_reply_keeps_the_newest_that_fit() {
        let comments: Vec<WireComment> = (0..400)
            .map(|i| WireComment {
                id: i.to_string(),
                author: "712020:ada".into(),
                author_name: "Álvaro Pérez".into(),
                body: "x".repeat(300),
                at: "2026-12-23T09:58:00Z".into(),
            })
            .collect();
        let (line, dropped) = fit_comments(&comments);
        assert!(line.len() <= MAX_REPLY);
        assert!(dropped > 0 && dropped < comments.len());
        let reply: Value = serde_json::from_str(&line).unwrap();
        let kept = reply["comments"].as_array().unwrap();
        assert_eq!(kept.len(), 400 - dropped);
        assert_eq!(kept[0]["id"], dropped.to_string());
        assert_eq!(kept.last().unwrap()["id"], "399");
        assert!(comments_line(&comments[dropped - 1..]).len() > MAX_REPLY);
    }
}
