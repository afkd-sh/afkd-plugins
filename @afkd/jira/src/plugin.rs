//! What the plugin answers afkd: each request, and what it keeps between them.
//!
//! - **Arming reaches nothing**: an outage when a service arms is a poll's idle beat, not a
//!   refused service.
//! - **A claim is deleted at `finish`.** One Jira could not be asked to delete is `held`:
//!   afkd keeps the key and sends `release` for it on a later beat.
//! - **A key names its site** by the whole url, so a `release` of another site's claim is
//!   answered `null`, and left for the service it is of.
//! - **A `call` needs no `hello`**: afkd may start a child for one call.
//! - **A brief over the reply line is handed over as a file**, written whole under the
//!   plugin's own directory, and deleted once the unit is finished or released.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::actions;
use crate::claim::ClaimKey;
use crate::common::{file_safe, write_private, Clock, Diag, CALL_BUDGET};
use crate::issue::{is_afkd, Intake};
use crate::rfc3339;
use crate::settings::intake_config;
use crate::wire::{
    fit_comments, fit_poll, with_brief_from, FileSource, Request, WireComment, WireUnit, PROTO,
};
use crate::TASK_FILE;

/// The `issue` kind.
pub(crate) const KIND: &str = "issue";

/// The optional calls this plugin answers, as `hello` lists them.
const CALLS: &[&str] = &["release", "renew", "comments"];

/// The sentence ending a process afkd is out of step with.
const BEFORE_HELLO: &str = "afkd sent a call before a `hello` this plugin accepted";

/// What a request is answered with.
pub(crate) enum Answer {
    /// One reply line.
    Reply(String),
    /// Nothing: the process ends, saying why.
    Fatal(String),
}

fn reply(value: Value) -> Answer {
    Answer::Reply(value.to_string())
}

/// What is kept of a unit while its run goes on.
struct Live {
    /// The issue's key, `OPS-7`.
    issue: String,
    /// The account afkd writes as.
    me: String,
    /// The ids of the comments afkd has been told of.
    reported: HashSet<String>,
}

/// An armed service.
struct Armed {
    intake: Intake,
    /// The plugin's own directory, as `hello` named it.
    state_dir: Option<PathBuf>,
    /// The units handed over and not finished, by key.
    live: HashMap<String, Live>,
}

/// The plugin's whole state.
pub(crate) struct Plugin {
    clock: Box<dyn Clock>,
    diag: Box<dyn Diag>,
    armed: Option<Armed>,
}

impl Plugin {
    /// A plugin not yet armed.
    pub(crate) fn new(clock: Box<dyn Clock>, diag: Box<dyn Diag>) -> Self {
        Self {
            clock,
            diag,
            armed: None,
        }
    }

    /// Answer one request.
    pub(crate) fn answer(&mut self, request: Request) -> Answer {
        let (clock, diag, armed) = (&*self.clock, &*self.diag, &mut self.armed);
        match request {
            Request::Hello {
                proto,
                kind,
                settings,
                owner,
                state_dir,
            } => {
                *armed = arm(proto, &kind, &settings, owner, state_dir.map(PathBuf::from))
                    .map_err(|problem| diag.err(&problem))
                    .ok();
                match armed {
                    Some(_) => reply(json!({ "ok": true, "proto": PROTO, "calls": CALLS })),
                    None => reply(json!({ "ok": false, "proto": PROTO })),
                }
            }
            Request::Poll => on_armed(armed, clock, |a, deadline| a.poll(deadline, clock, diag)),
            Request::Finish { key } => on_armed(armed, clock, |a, _| a.finish(&key, diag)),
            Request::Release { key } => on_armed(armed, clock, |a, _| a.release(&key, diag)),
            Request::Renew { key, renewal } => {
                on_armed(armed, clock, |a, _| a.renew(&key, renewal, diag))
            }
            Request::Comments { key } => on_armed(armed, clock, |a, _| a.comments(&key, diag)),
            Request::Call {
                action,
                args,
                proto,
            } => {
                if armed.is_none() {
                    match proto {
                        None => return Answer::Fatal(BEFORE_HELLO.into()),
                        Some(proto) if proto != PROTO => {
                            return refuse(other_protocol(proto), diag)
                        }
                        Some(_) => {}
                    }
                }
                call(&action, &args, clock, diag)
            }
            Request::Unknown => {
                diag.err(&"afkd sent a call this plugin did not list in its `hello` reply");
                reply(json!({ "ok": false }))
            }
        }
    }
}

fn other_protocol(proto: u32) -> String {
    format!("afkd speaks plugin protocol {proto}, and this plugin speaks {PROTO}")
}

/// The refusal of a call, diagnosed too.
fn refuse(error: String, diag: &dyn Diag) -> Answer {
    diag.err(&error);
    reply(json!({ "ok": false, "error": error }))
}

/// Do the action a slot called, under the call's own budget.
fn call(action: &str, args: &Map<String, Value>, clock: &dyn Clock, diag: &dyn Diag) -> Answer {
    let deadline = clock.now() + CALL_BUDGET;
    match actions::answer(action, args, deadline, diag) {
        Some(line) => Answer::Reply(line),
        None => refuse(format!("no action `{action}`"), diag),
    }
}

/// Arm the kind `hello` names over its settings, claiming as `owner` and keeping the
/// plugin's directory `state_dir`, or say why not. afkd has already held the block to the
/// manifest, so what can be wrong here is the protocol, the kind, a missing owner, or a rule
/// the manifest cannot express.
fn arm(
    proto: u32,
    kind: &str,
    settings: &Value,
    owner: String,
    state_dir: Option<PathBuf>,
) -> Result<Armed, String> {
    if proto != PROTO {
        return Err(other_protocol(proto));
    }
    if kind != KIND {
        return Err(format!("kind `{kind}` is not provided by @afkd/jira"));
    }
    if owner.is_empty() {
        return Err(
            "afkd did not say who claims; @afkd/jira needs an afkd whose `hello` carries \
             `owner`"
                .to_string(),
        );
    }
    let config = intake_config(settings).map_err(|e| format!("trigger {kind}: {e}"))?;
    Ok(Armed {
        intake: Intake::new(config, owner),
        state_dir,
        live: HashMap::new(),
    })
}

/// Run `f` on the armed service under the call's [`CALL_BUDGET`], cleared once the reply is
/// built, or end the process, since afkd sends nothing but `hello` before a `hello` it has
/// seen accepted.
fn on_armed(
    armed: &mut Option<Armed>,
    clock: &dyn Clock,
    f: impl FnOnce(&mut Armed, Instant) -> Answer,
) -> Answer {
    let Some(armed) = armed else {
        return Answer::Fatal(BEFORE_HELLO.into());
    };
    let deadline = clock.now() + CALL_BUDGET;
    armed.intake.client().set_deadline(Some(deadline));
    let answer = f(armed, deadline);
    armed.intake.client().set_deadline(None);
    answer
}

fn idle() -> Answer {
    reply(json!({ "fire": false }))
}

/// Where the brief of the unit under `key` is written: `<state_dir>/task-files/` and the key
/// as one file name, so that a child restarted since finds the folder by the key alone.
fn task_files_dir(state_dir: &Path, key: &str) -> PathBuf {
    state_dir.join("task-files").join(file_safe(key))
}

/// How a claim's deletion went.
enum Dropped {
    /// The marker is gone, deleted now or before.
    Gone,
    /// Jira refused for good, so the marker stays until it expires: nothing is left to try.
    Refused,
    /// Jira could not be asked: try again later.
    Owed,
}

impl Armed {
    /// One beat. A site that cannot be read is an idle one, diagnosed.
    fn poll(&mut self, deadline: Instant, clock: &dyn Clock, diag: &dyn Diag) -> Answer {
        let unit = match self.intake.claim_next(deadline, clock, diag) {
            Ok(Some(unit)) => unit,
            Ok(None) => return idle(),
            Err(e) => {
                diag.err(&e);
                return idle();
            }
        };
        self.hand_over(unit, diag)
    }

    /// The `poll` reply that hands `unit` over, cut to the line, keeping the unit live.
    fn hand_over(&mut self, unit: WireUnit, diag: &dyn Diag) -> Answer {
        // A brief the line would cut is handed over whole as a file when that can be
        // written; the cut is the fallback.
        let fitted = match fit_poll(&unit) {
            Some(cut) if cut.brief_cut => {
                let spilled = self
                    .spill_brief(&unit, diag)
                    .and_then(|spilled| fit_poll(&spilled));
                if spilled.is_some() {
                    diag.err(&format_args!(
                        "the brief for {} is over afkd's 64 KiB plugin line and is handed over \
                         whole as task/README.md",
                        unit.id
                    ));
                }
                spilled.or(Some(cut))
            }
            other => other,
        };
        let Some(fitted) = fitted else {
            // Nothing can be handed over, so the claim is taken back before the service
            // ends.
            if let Some(key) = ClaimKey::parse(&unit.key) {
                self.drop_claim(&key, diag);
            }
            self.remove_task_files(&unit.key, diag);
            return Answer::Fatal(format!(
                "{} cannot be handed to afkd: even with its description and brief cut away, \
                 the unit is over afkd's 64 KiB plugin line",
                unit.id
            ));
        };
        if fitted.description_cut {
            diag.err(&format_args!(
                "the description field of {} was cut to fit afkd's 64 KiB plugin line",
                unit.id
            ));
        }
        if fitted.brief_cut {
            diag.err(&format_args!(
                "the brief for {} was cut to fit afkd's 64 KiB plugin line",
                unit.id
            ));
        }
        self.live.insert(
            unit.key,
            Live {
                issue: unit.id,
                me: unit.me,
                reported: unit.seen.into_iter().collect(),
            },
        );
        Answer::Reply(fitted.line)
    }

    /// Write the brief of `unit`, whole, in its [`task_files_dir`], and return `unit` with
    /// its `task/README.md` entry a `from` that file. `None`, with why said, when there is
    /// no `state_dir` or the file cannot be written.
    fn spill_brief(&self, unit: &WireUnit, diag: &dyn Diag) -> Option<WireUnit> {
        let Some(state_dir) = &self.state_dir else {
            diag.err(&format_args!(
                "the brief for {} is not written whole: afkd sent no state_dir",
                unit.id
            ));
            return None;
        };
        let brief = unit.files.iter().find(|f| f.path == TASK_FILE)?;
        let FileSource::Text(text) = &brief.source else {
            return None;
        };
        let path = task_files_dir(state_dir, &unit.key).join("README.md");
        if let Err(e) = write_private(&path, text) {
            diag.err(&format_args!(
                "the brief for {} is not written whole: cannot write {}: {e}",
                unit.id,
                path.display()
            ));
            return None;
        }
        Some(with_brief_from(unit, &path.to_string_lossy()))
    }

    /// Delete the folder [`spill_brief`](Self::spill_brief) wrote for the unit under `key`,
    /// if there is one. One that cannot be deleted is said and left.
    fn remove_task_files(&self, key: &str, diag: &dyn Diag) {
        let Some(state_dir) = &self.state_dir else {
            return;
        };
        let dir = task_files_dir(state_dir, key);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => diag.err(&format_args!("cannot delete {}: {e}", dir.display())),
        }
    }

    /// The claim `key` names, if it is one of this service's site.
    fn own_key(&self, key: &str) -> Option<ClaimKey> {
        ClaimKey::parse(key).filter(|key| key.site == self.intake.site())
    }

    /// Delete the claim `key` names, diagnosing a failure.
    fn drop_claim(&self, key: &ClaimKey, diag: &dyn Diag) -> Dropped {
        match self.intake.drop_claim(key) {
            Ok(()) => Dropped::Gone,
            Err(e) => {
                let owed = e.transient();
                diag.err(&e);
                if owed {
                    Dropped::Owed
                } else {
                    Dropped::Refused
                }
            }
        }
    }

    /// The run is over: delete its claim, or hold the key for a later `release`.
    fn finish(&mut self, key: &str, diag: &dyn Diag) -> Answer {
        self.live.remove(key);
        // afkd copies no more of its files in.
        self.remove_task_files(key, diag);
        let Some(claim) = self.own_key(key) else {
            diag.err(&format_args!("finish for {key}, which names no claim here"));
            return reply(json!({ "ok": true }));
        };
        match self.drop_claim(&claim, diag) {
            Dropped::Gone | Dropped::Refused => reply(json!({ "ok": true })),
            Dropped::Owed => reply(json!({ "ok": true, "held": true })),
        }
    }

    /// Delete a claim no run holds: a crashed run's, a `held` finish's, or a unit handed
    /// back. A claim never moves its issue, so there is nothing else to undo.
    fn release(&mut self, key: &str, diag: &dyn Diag) -> Answer {
        let live = self.live.remove(key);
        let Some(claim) = self.own_key(key) else {
            return reply(json!({ "released": null }));
        };
        self.remove_task_files(key, diag);
        let released = match self.drop_claim(&claim, diag) {
            Dropped::Gone => {
                let issue = live.map_or_else(|| format!("issue {}", claim.issue), |l| l.issue);
                diag.narrate(&format!("[jira] released claim on {issue}"));
                true
            }
            // Answered as released, so that afkd stops asking for what Jira will not do.
            Dropped::Refused => true,
            Dropped::Owed => false,
        };
        reply(json!({ "released": released }))
    }

    /// Renew a live unit's claim.
    fn renew(&self, key: &str, renewal: u64, diag: &dyn Diag) -> Answer {
        let Some(claim) = self.own_key(key).filter(|_| self.live.contains_key(key)) else {
            diag.err(&format_args!(
                "renew for {key}, which this plugin holds no claim on"
            ));
            return reply(json!({ "ok": false }));
        };
        if let Err(e) = self.intake.renew(&claim, renewal) {
            diag.err(&e);
        }
        reply(json!({ "ok": true }))
    }

    /// A live unit's comments afkd has not been told of, oldest first, afkd's own left out.
    /// `null` when they could not be read.
    fn comments(&mut self, key: &str, diag: &dyn Diag) -> Answer {
        let null = || reply(json!({ "comments": null }));
        let claim = self.own_key(key);
        let (Some(claim), Some(live)) = (claim, self.live.get_mut(key)) else {
            diag.err(&format_args!(
                "comments for {key}, which this plugin holds no claim on"
            ));
            return null();
        };
        let all = match self.intake.client().comments(claim.issue) {
            Ok(all) => all,
            Err(e) => {
                diag.err(&e);
                return null();
            }
        };
        let fresh: Vec<WireComment> = all
            .into_iter()
            .filter(|c| !is_afkd(c, &live.me) && !live.reported.contains(&c.id.to_string()))
            .map(|c| WireComment {
                id: c.id.to_string(),
                author: c.author,
                author_name: c.author_name,
                body: c.text,
                at: rfc3339::format(c.created),
            })
            .collect();
        let (line, dropped) = fit_comments(&fresh);
        if dropped > 0 {
            diag.err(&format_args!(
                "{dropped} comments on {} did not fit afkd's 64 KiB plugin line and were not \
                 delivered",
                live.issue
            ));
        }
        live.reported.extend(fresh.into_iter().map(|c| c.id));
        Answer::Reply(line)
    }
}
