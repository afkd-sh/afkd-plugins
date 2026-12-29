//! The plugin wire, as this plugin speaks it: the requests afkd sends, the replies
//! written back, and the one budget every reply line lives under.
//!
//! The protocol is afkd's (`docs/plugins.md`, "The trigger protocol"): one
//! newline-delimited JSON request at a time on stdin, one reply line each on stdout.
//! Nothing here is `deny_unknown_fields`, because the wire is additive within a `proto`:
//! a newer afkd's extra field must not break this plugin.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::board::Comment;
use crate::handles::CardFields;
use crate::rfc3339;

/// The plugin protocol version this plugin speaks.
pub(crate) const PROTO: u32 = 2;

/// The longest reply line afkd reads, **before** its newline: afkd caps a line at 64 KiB
/// including the `\n`, and a line of exactly 64 KiB not ending in one is over the cap.
pub(crate) const MAX_REPLY: usize = 64 * 1024 - 1;

/// The longest reply to a `call` afkd reads, before its newline: afkd takes a call's reply
/// up to 8 MiB including the `\n`, so a page of handles with their fields fits.
pub(crate) const MAX_CALL_REPLY: usize = 8 * 1024 * 1024 - 1;

/// One request, internally tagged on `call`.
#[derive(Debug, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Sent once, when the service arms: the protocol, the kind, the settings block, and
    /// who is asking — the configured service (instance suffix stripped), every service
    /// the daemon runs, and this afkd process's claim owner. The three identity fields
    /// decode to empty when an older afkd leaves them out, so the refusal names them
    /// rather than the line failing to decode. `state_dir` is the plugin's own directory,
    /// which outlives the child.
    Hello {
        proto: u32,
        kind: String,
        settings: serde_json::Value,
        #[serde(default)]
        service: String,
        #[serde(default)]
        roster: Vec<String>,
        #[serde(default)]
        owner: String,
        #[serde(default)]
        state_dir: Option<String>,
    },
    /// Sent once a beat.
    Poll,
    /// Sent after a unit's run ends.
    Finish {
        key: String,
        outcome: UnitOutcome,
        facts: Facts,
    },
    /// A leftover journal key, a `held` finish's, a unit whose `on_claim` failed, or a
    /// unit handed back by a stop.
    Release {
        key: String,
        /// Set by afkd on the last of those alone: the unit was claimed and handed
        /// straight back, so nothing ran on it.
        #[serde(default)]
        handed_back: bool,
    },
    /// A live claim's periodic renewal, counting from 1.
    Renew { key: String, renewal: u64 },
    /// The mid-run watch's read of a unit's comments.
    Comments { key: String },
    /// The attempt's verdict, with afkd's own and the attempt's scratch directory.
    Classify {
        scratch: String,
        outcome: UnitOutcome,
    },
    /// Attempt `n` of `max` faulted, with the fault's own sentence.
    AttemptFailed {
        key: String,
        n: u32,
        max: u32,
        #[serde(default)]
        reason: Option<String>,
    },
    /// One action a slot of afkd's calls, by its own name, its arguments bound by
    /// parameter name — the item it acts on among them, as the handle of a unit this
    /// plugin handed over. Answered by every proto 2 plugin, so it is never listed. A child
    /// afkd starts for this one call gets no `hello`: the call carries the `proto` a `hello`
    /// would have, and the `state_dir` of the plugin's own directory, which `hello` would
    /// have named too.
    Call {
        action: String,
        #[serde(default)]
        args: serde_json::Map<String, serde_json::Value>,
        #[serde(default)]
        proto: Option<u32>,
        #[serde(default)]
        state_dir: Option<String>,
    },
    /// A call from a later afkd.
    #[serde(other)]
    Unknown,
}

/// A unit's terminal disposition, as `finish` and `classify` spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UnitOutcome {
    /// An attempt completed cleanly.
    Clean,
    /// An attempt asked for human input (the badge and the owner marker).
    Park,
    /// Every attempt faulted.
    Failed,
}

/// The `finish` envelope's `facts`: what the run did. Only the fields the backstop reads
/// are decoded; the rest (`duration_ms`, `cost`, `turns`, `tokens`, `run_name`) is
/// ignored — a comment that names them is afkd's to interpolate.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Facts {
    /// The run's terminal control-flow word: `proceed`, `break` or `fault`.
    pub(crate) signal: String,
    /// A fault's own sentence; `null` otherwise.
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl Facts {
    /// The facts of a run that proceeded — afkd's `RunFacts::none`.
    #[cfg(test)]
    pub(crate) fn none() -> Self {
        Self {
            signal: "proceed".to_string(),
            reason: None,
        }
    }

    /// The fault's sentence, when the run faulted.
    pub(crate) fn fault(&self) -> Option<&str> {
        match self.signal.as_str() {
            "fault" => Some(self.reason.as_deref().unwrap_or("")),
            _ => None,
        }
    }
}

/// One work item handed over in a `poll` reply.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireUnit {
    pub(crate) id: String,
    pub(crate) key: String,
    /// The claimed card's handle fields, every one the manifest's `Card` declares.
    pub(crate) fields: CardFields,
    pub(crate) thread: String,
    pub(crate) seen: Vec<String>,
    #[serde(rename = "self")]
    pub(crate) me: String,
    pub(crate) env: BTreeMap<String, String>,
    /// The values every slot of the kind is passed beside the run and the card, by name.
    pub(crate) args: Map<String, Value>,
    pub(crate) files: Vec<WireFile>,
}

/// A handle as a read's reply carries it, every one but the claimed card: its `id`, its key
/// (`trello:<Trello's id>`), and its fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireHandle<F> {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) fields: F,
}

/// One file of the attempt's task folder, as data: afkd writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireFile {
    /// Where it lands, under `task/`.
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

impl WireFile {
    /// A file at `path` holding `text`.
    pub(crate) fn text(path: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            source: FileSource::Text(text.into()),
        }
    }

    /// A file at `path` that afkd copies from the absolute path `from`.
    pub(crate) fn from_path(path: impl Into<String>, from: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            source: FileSource::From(from.into()),
        }
    }
}

/// One comment in a `comments` reply, and in a card's `comments.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireComment {
    pub(crate) id: String,
    pub(crate) author: String,
    pub(crate) author_name: String,
    pub(crate) body: String,
    pub(crate) at: String,
}

impl From<&Comment> for WireComment {
    fn from(comment: &Comment) -> Self {
        Self {
            id: comment.id.clone(),
            author: comment.author.clone(),
            author_name: comment.author_name.clone(),
            body: comment.text.clone(),
            at: rfc3339::format_utc(comment.posted_at),
        }
    }
}

/// The `poll` reply that hands `unit` over, serialized.
pub(crate) fn fire_line(unit: &WireUnit) -> String {
    serde_json::json!({ "fire": true, "unit": unit }).to_string()
}

/// The `comments` reply over `comments`, serialized.
pub(crate) fn comments_line(comments: &[WireComment]) -> String {
    serde_json::json!({ "comments": comments }).to_string()
}

/// A `poll` reply [`fit_poll`] made fit: the line, and whether it cut the brief.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fitted {
    pub(crate) line: String,
    /// Whether the `task/README.md` brief was cut.
    pub(crate) brief_cut: bool,
}

/// What a cut brief's trailer says about the rest: the card's whole description and comments
/// are in the task folder's two card files when `unit` hands both over, else the rest is
/// nowhere in it.
fn rest_of(unit: &WireUnit) -> &'static str {
    let has = |path: &str| unit.files.iter().any(|f| f.path == path);
    if has(crate::DESCRIPTION_TASK_FILE) && has(crate::COMMENTS_TASK_FILE) {
        "the card's whole description and comments are in description.md and comments.json"
    } else {
        "the rest is not in the task folder"
    }
}

/// `text`'s first `n` bytes and the trailer saying that `what` was cut there, of how many
/// bytes, and where the rest is: `rest`.
fn cut_text(text: &str, n: usize, what: &str, rest: &str) -> String {
    format!(
        "{}\n\n[afkd-trello: this {what} was cut at {n} of {} bytes to fit afkd's 64 KiB \
         plugin line; {rest}]",
        &text[..n],
        text.len()
    )
}

/// `unit` with its `task/README.md` entry a file afkd copies from the absolute path `path`,
/// in place of the text it carried.
pub(crate) fn with_brief_from(unit: &WireUnit, path: &str) -> WireUnit {
    let mut unit = unit.clone();
    for file in &mut unit.files {
        if file.path == crate::TASK_FILE {
            *file = WireFile::from_path(crate::TASK_FILE, path);
        }
    }
    unit
}

/// The longest prefix of `text`, in bytes and at a char boundary, whose `line` is no longer
/// than [`MAX_REPLY`], or `None` when not even the empty prefix's is. The line only grows
/// with the prefix, so the search is a binary search over byte offsets, each rounded down to
/// a char boundary.
fn longest_fitting(text: &str, line: impl Fn(usize) -> String) -> Option<usize> {
    let floor = |mut n: usize| {
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        n
    };
    if line(0).len() > MAX_REPLY {
        return None;
    }
    let (mut fits, mut over) = (0, text.len());
    while over - fits > 1 {
        let mid = floor(fits + (over - fits) / 2);
        if mid == fits {
            break;
        }
        if line(mid).len() <= MAX_REPLY {
            fits = mid;
        } else {
            over = mid;
        }
    }
    Some(fits)
}

/// Fit a `poll` reply under [`MAX_REPLY`], and return the line and whether it cut the brief:
/// nothing is cut when it fits as it is, else only the unit's `task/README.md` text is.
///
/// The cut keeps the longest prefix, at a char boundary, that still fits beside a trailer
/// saying the brief was cut and where the rest is: the card's description and comments, whole
/// in the task folder's card files when the unit hands them over, else nowhere in the task
/// folder. `None` when the unit's brief is no inline text, or when not even the trailer alone
/// fits, which only a unit whose *other* fields overflow can reach.
pub(crate) fn fit_poll(unit: &WireUnit) -> Option<Fitted> {
    let line = fire_line(unit);
    if line.len() <= MAX_REPLY {
        return Some(Fitted {
            line,
            brief_cut: false,
        });
    }
    let brief = unit.files.iter().position(|f| f.path == crate::TASK_FILE)?;
    let FileSource::Text(text) = &unit.files[brief].source else {
        return None;
    };
    let rest = rest_of(unit);
    let with_brief = |n: usize| {
        let mut cut = unit.clone();
        cut.files[brief].source = FileSource::Text(cut_text(text, n, "brief", rest));
        fire_line(&cut)
    };
    let n = longest_fitting(text, with_brief)?;
    Some(Fitted {
        line: with_brief(n),
        brief_cut: true,
    })
}

/// Fit a `comments` reply under [`MAX_REPLY`] by keeping the **newest** comments that fit,
/// oldest-first as `comments` is ordered. Returns the line and how many of the oldest were
/// left out.
pub(crate) fn fit_comments(comments: &[WireComment]) -> (String, usize) {
    // `{"comments":[` + the elements joined by `,` + `]}`: compact JSON serializes an
    // array element exactly as it serializes alone, so the line's length is additive.
    let frame = comments_line(&[]).len();
    let mut len = frame;
    let mut kept = 0;
    for comment in comments.iter().rev() {
        let size = serde_json::to_string(comment).map_or(usize::MAX, |s| s.len());
        let step = size.saturating_add(usize::from(kept > 0));
        if len.saturating_add(step) > MAX_REPLY {
            break;
        }
        len += step;
        kept += 1;
    }
    let dropped = comments.len() - kept;
    (comments_line(&comments[dropped..]), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trello unit as the plugin hands one over: the short link as the id, the card's
    /// ObjectId as the key, the four env names the skill reads.
    fn unit(text: &str) -> WireUnit {
        WireUnit {
            id: "9Ywonlbz".into(),
            key: "trello:6a4dd5de1234abcd5678ef90".into(),
            fields: CardFields {
                number: 12,
                name: "修复 the retry storm 🚨".into(),
                url: "https://trello.com/c/9Ywonlbz/12-retry-storm".into(),
                description_file: None,
                comments_file: None,
                description: "It retries forever.".into(),
                board: "BID".into(),
                list: "Up for Grabs".into(),
                labels: vec!["afkd/ready".into(), "Väntar på svar".into()],
                members: vec!["otto".into()],
                due: None,
                due_complete: false,
                archived: false,
                created_at: 1_793_607_330_000,
                last_activity_at: 1_793_607_400_000,
            },
            thread: "9Ywonlbz".into(),
            seen: vec!["6a4dd5e01234abcd5678ef92".into()],
            me: "5f4d1c2b9a0000000000cc03".into(),
            env: BTreeMap::from([
                ("TRELLO_API_KEY".to_string(), "k".to_string()),
                ("TRELLO_BOARD_ID".to_string(), "BID".to_string()),
                (
                    "TRELLO_CARD_ID".to_string(),
                    "6a4dd5de1234abcd5678ef90".to_string(),
                ),
                ("TRELLO_TOKEN".to_string(), "t".to_string()),
            ]),
            args: Map::from_iter([(
                "account".to_string(),
                serde_json::json!({
                    "api_key": "k",
                    "token": "t",
                    "base_url": "https://api.trello.com/1",
                }),
            )]),
            files: vec![WireFile::text(crate::TASK_FILE, text)],
        }
    }

    /// afkd's own request shapes decode — every optional call this plugin answers among
    /// them — and an extra field from a later afkd is ignored.
    #[test]
    fn afkd_requests_decode() {
        let finish: Request = serde_json::from_str(
            r#"{"call":"finish","id":"9Ywonlbz","key":"c#m","outcome":"park",
                "facts":{"signal":"fault","reason":"parked: awaiting a human reply",
                         "duration_ms":168000,"cost":0.4217,"turns":null,"tokens":null,
                         "run_name":"260925-100400-unit-9Ywonlbz-1"},"later":1}"#,
        )
        .unwrap();
        let Request::Finish {
            key,
            outcome,
            facts,
        } = finish
        else {
            panic!("{finish:?}");
        };
        assert_eq!(key, "c#m");
        assert_eq!(outcome, UnitOutcome::Park);
        assert_eq!(
            facts,
            Facts {
                signal: "fault".into(),
                reason: Some("parked: awaiting a human reply".into()),
            }
        );
        assert_eq!(facts.fault(), Some("parked: awaiting a human reply"));
        assert_eq!(Facts::none().fault(), None);

        let classify: Request = serde_json::from_str(
            r#"{"call":"classify","key":"c#m","scratch":"/tmp/s 監視","outcome":"failed"}"#,
        )
        .unwrap();
        assert!(matches!(
            &classify,
            Request::Classify { scratch, outcome: UnitOutcome::Failed } if scratch == "/tmp/s 監視"
        ));
        let failed: Request = serde_json::from_str(
            r#"{"call":"attempt_failed","key":"c#m","n":1,"max":2,"reason":null}"#,
        )
        .unwrap();
        assert!(matches!(
            &failed,
            Request::AttemptFailed { key, n: 1, max: 2, reason: None } if key == "c#m"
        ));
    }

    /// A `call` decodes with its arguments as afkd bound them, the card's handle among
    /// them; a top-level `key` an older afkd sent is not read, and a call that leaves
    /// `args` out still decodes, for the plugin to refuse by name.
    #[test]
    fn a_call_decodes_with_its_args() {
        let call: Request = serde_json::from_str(
            r#"{"call":"call","action":"move_to",
                "args":{"card":{"id":"9Ywonlbz","key":"c#m"},"list":"Blockerat / Väntar",
                        "at":"Bottom"},
                "key":"other#claim","later":1}"#,
        )
        .unwrap();
        let Request::Call {
            action,
            args,
            proto,
            state_dir,
        } = call
        else {
            panic!("{call:?}");
        };
        assert_eq!(action, "move_to");
        assert_eq!(state_dir, None, "a slot's call names no directory");
        assert_eq!(args["card"]["key"], "c#m");
        assert_eq!(args["list"], "Blockerat / Väntar");
        assert_eq!(args["at"], "Bottom");
        assert_eq!(proto, None, "a trigger child's call names no protocol");
        assert!(
            !args.contains_key("key"),
            "the stray key is not an argument"
        );

        let bare: Request = serde_json::from_str(r#"{"call":"call","action":"archive"}"#).unwrap();
        assert!(matches!(
            bare,
            Request::Call { action, args, proto: None, state_dir: None }
                if action == "archive" && args.is_empty()
        ));
    }

    /// The `call` a child afkd starts for one call gets, with no `hello` before it: it
    /// names the `proto` a `hello` would have, and a line from a later afkd with more
    /// fields still decodes.
    #[test]
    fn a_one_shot_call_decodes_with_its_proto() {
        let call: Request = serde_json::from_str(
            r#"{"call":"call","proto":2,"action":"cards",
                "args":{"acct":{"api_key":"k","token":"t","base_url":"http://127.0.0.1:1/1"},
                        "board":"https://trello.com/b/BID/x","limit":5},
                "state_dir":"/srv/afkd/plugin-state/@afkd/trello","later":1}"#,
        )
        .unwrap();
        let Request::Call {
            action,
            args,
            proto,
            state_dir,
        } = call
        else {
            panic!("{call:?}");
        };
        assert_eq!((action.as_str(), proto), ("cards", Some(2)));
        assert_eq!(
            state_dir.as_deref(),
            Some("/srv/afkd/plugin-state/@afkd/trello")
        );
        assert_eq!(args["acct"]["token"], "t");
        assert_eq!(args["limit"], 5);
    }

    /// The `hello` afkd writes: the identity it carries decodes, and one without it (an
    /// older afkd) still decodes, to the empty identity the arm refuses by name.
    #[test]
    fn a_hello_decodes_with_and_without_the_identity() {
        let hello: Request = serde_json::from_str(
            r#"{"call":"hello","proto":2,"kind":"card","service":"afkd::develop",
                "roster":["afkd::develop","afkd::discuss"],"owner":"afkd-4242",
                "settings":{"board":"https://trello.com/b/BID/x"}}"#,
        )
        .unwrap();
        let Request::Hello {
            service,
            roster,
            owner,
            state_dir,
            ..
        } = hello
        else {
            panic!("{hello:?}");
        };
        assert_eq!(service, "afkd::develop");
        assert_eq!(roster, ["afkd::develop", "afkd::discuss"]);
        assert_eq!(owner, "afkd-4242");
        assert_eq!(state_dir, None, "an afkd that names no directory");

        let bare: Request =
            serde_json::from_str(r#"{"call":"hello","proto":2,"kind":"card","settings":{}}"#)
                .unwrap();
        assert!(matches!(
            bare,
            Request::Hello { service, roster, owner, state_dir: None, .. }
                if service.is_empty() && roster.is_empty() && owner.is_empty()
        ));
    }

    /// A `hello` that names the plugin's own directory decodes it, wide characters and all.
    #[test]
    fn a_hello_decodes_the_state_dir_it_names() {
        let hello: Request = serde_json::from_str(
            r#"{"call":"hello","proto":2,"kind":"card","settings":{},"service":"afkd::develop",
                "roster":[],"owner":"afkd-4242",
                "state_dir":"/home/you/.local/state/afkd/plugin-state/@afkd/trello 監視"}"#,
        )
        .unwrap();
        assert!(matches!(
            hello,
            Request::Hello { state_dir: Some(dir), .. }
                if dir == "/home/you/.local/state/afkd/plugin-state/@afkd/trello 監視"
        ));
    }

    /// A file serializes as its path and exactly one source: `text` for inline text, `from`
    /// for a file afkd copies in.
    #[test]
    fn a_file_serializes_with_one_source() {
        assert_eq!(
            serde_json::to_value(WireFile::text("task/README.md", "# 修复")).unwrap(),
            serde_json::json!({"path": "task/README.md", "text": "# 修复"})
        );
        assert_eq!(
            serde_json::to_value(WireFile::from_path(
                "task/shot.png",
                "/state/task-files/k/shot.png"
            ))
            .unwrap(),
            serde_json::json!({"path": "task/shot.png", "from": "/state/task-files/k/shot.png"})
        );
    }

    /// A `from` entry beside an oversized brief is left as it is when the brief is cut.
    #[test]
    fn a_from_entry_is_left_alone_when_the_brief_is_cut() {
        let mut u = unit(&"看起来不对 🚨 — ".repeat(8_000));
        u.files.push(WireFile::from_path(
            "task/shot.png",
            "/state/task-files/k/shot.png",
        ));
        let fitted = fit_poll(&u).expect("the cut fits");
        assert!(fitted.brief_cut);
        let reply: serde_json::Value = serde_json::from_str(&fitted.line).unwrap();
        assert_eq!(
            reply["unit"]["files"][1],
            serde_json::json!({"path": "task/shot.png", "from": "/state/task-files/k/shot.png"})
        );
        assert!(reply["unit"]["files"][0]["text"].is_string());
    }

    #[test]
    fn a_reply_that_fits_is_left_alone() {
        let u = unit("修复 the retry storm 🚨\n\nIt retries forever.");
        assert_eq!(
            fit_poll(&u),
            Some(Fitted {
                line: fire_line(&u),
                brief_cut: false
            })
        );
    }

    /// A brief far over the line, made of multi-byte text so a byte cut would split a
    /// character: the line fits, decodes, ends in the trailer, and keeps as much of the
    /// brief as the budget allows (within one character of the limit).
    #[test]
    fn an_oversized_brief_is_cut_at_a_char_boundary_to_fit() {
        let body = "看起来不对 🚨 — ".repeat(8_000);
        let u = unit(&body);
        let Fitted { line, brief_cut } = fit_poll(&u).expect("the cut fits");
        assert!(brief_cut);
        assert!(line.len() <= MAX_REPLY, "{}", line.len());
        assert!(
            line.len() > MAX_REPLY - 8,
            "the cut wastes budget: {}",
            line.len()
        );
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        let text = reply["unit"]["files"][0]["text"].as_str().unwrap();
        assert!(
            text.ends_with("plugin line; the rest is not in the task folder]"),
            "{}",
            &text[text.len() - 200..]
        );
        assert!(
            text.contains(&format!("of {} bytes", body.len())),
            "names the whole size"
        );
        assert!(body.starts_with(text.split("\n\n[afkd-trello:").next().unwrap()));
        // Everything but the brief is untouched.
        assert_eq!(reply["unit"]["key"], "trello:6a4dd5de1234abcd5678ef90");
        assert_eq!(reply["unit"]["env"]["TRELLO_TOKEN"], "t");
        assert!(
            reply["unit"]["fields"].get("description").is_none(),
            "no reply carries the description"
        );
        assert_eq!(
            reply["unit"]["args"],
            serde_json::to_value(&u.args).unwrap(),
            "the account survives the cut"
        );
        assert_eq!(reply["unit"]["args"]["account"]["token"], "t");
    }

    /// A brief cut beside the two card files says the card's whole description and comments
    /// are in them, and leaves both entries as they are.
    #[test]
    fn a_brief_cut_beside_the_card_files_says_they_hold_the_rest() {
        let mut u = unit(&"看起来不对 🚨 — ".repeat(8_000));
        u.files.push(WireFile::from_path(
            crate::DESCRIPTION_TASK_FILE,
            "/state/cards/c/description.md",
        ));
        u.files.push(WireFile::from_path(
            crate::COMMENTS_TASK_FILE,
            "/state/cards/c/comments.json",
        ));
        let fitted = fit_poll(&u).expect("the cut fits");
        assert!(fitted.brief_cut);
        assert!(fitted.line.len() <= MAX_REPLY);
        let reply: serde_json::Value = serde_json::from_str(&fitted.line).unwrap();
        let text = reply["unit"]["files"][0]["text"].as_str().unwrap();
        assert!(
            text.ends_with(
                "plugin line; the card's whole description and comments are in description.md \
                 and comments.json]"
            ),
            "{}",
            &text[text.len() - 200..]
        );
        assert_eq!(
            reply["unit"]["files"][1],
            serde_json::json!({"path": "task/description.md",
                               "from": "/state/cards/c/description.md"})
        );
        assert_eq!(
            reply["unit"]["files"][2],
            serde_json::json!({"path": "task/comments.json",
                               "from": "/state/cards/c/comments.json"})
        );
    }

    /// `with_brief_from` swaps only the brief's entry for a `from` one, and a 100 KiB brief
    /// handed over that way fits the line whole, uncut.
    #[test]
    fn a_brief_given_as_a_file_fits_the_line_whole() {
        let mut u = unit(&"看起来不对 🚨 — ".repeat(8_000));
        u.files.push(WireFile::from_path(
            "task/shot.png",
            "/state/task-files/k/shot.png",
        ));
        assert!(fire_line(&u).len() > MAX_REPLY);
        let from = with_brief_from(&u, "/state/task-files/k/README.md");
        assert_eq!(from.files.len(), 2);
        assert_eq!(from.files[1], u.files[1]);
        let fitted = fit_poll(&from).expect("a path fits");
        assert!(!fitted.brief_cut);
        assert!(fitted.line.len() <= MAX_REPLY);
        let reply: serde_json::Value = serde_json::from_str(&fitted.line).unwrap();
        assert_eq!(
            reply["unit"]["files"][0],
            serde_json::json!({"path": "task/README.md", "from": "/state/task-files/k/README.md"})
        );
        assert_eq!(fitted.line, fire_line(&from));
    }

    /// A unit whose fields besides the brief overflow the line cannot be handed over at
    /// all, and says so rather than cutting the brief to nothing and still overflowing.
    #[test]
    fn a_unit_over_the_line_without_its_brief_does_not_fit() {
        let mut u = unit("short");
        u.seen = (0..4_000)
            .map(|i| format!("6a4dd5e01234abcd5678{i:04}"))
            .collect();
        assert_eq!(fit_poll(&u), None);
    }

    #[test]
    fn a_comments_reply_keeps_the_newest_that_fit() {
        let comments: Vec<WireComment> = (0..400)
            .map(|i| WireComment {
                id: i.to_string(),
                author: "5f4d1c2b9a0000000000aa01".into(),
                author_name: "Álvaro Pérez".into(),
                body: "x".repeat(300),
                at: "2026-09-25T09:58:00Z".into(),
            })
            .collect();
        let (line, dropped) = fit_comments(&comments);
        assert!(line.len() <= MAX_REPLY);
        assert!(dropped > 0 && dropped < comments.len());
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        let kept = reply["comments"].as_array().unwrap();
        assert_eq!(kept.len(), 400 - dropped);
        assert_eq!(kept.last().unwrap()["id"], "399", "the newest survive");
        assert_eq!(kept[0]["id"], dropped.to_string());
        // One more comment would not have fit.
        assert!(comments_line(&comments[dropped - 1..]).len() > MAX_REPLY);
    }
}
