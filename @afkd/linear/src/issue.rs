//! The `issue` kind's **vendor half**: the Linear side of afkd's unit spine, `@afkd/trello`'s
//! card kind re-seated on teams' issues.
//!
//! afkd keeps the spine — the cadence, the queue lane, the claim journal, the attempt loop,
//! the framing of `task/README.md`, the mid-run watch. What lives here is what only the tracker can
//! answer: the comment-lock claim, the eligibility gates, the blocked-by rule, the
//! parked-issue sweep and its ownership rule, the brief, the attempt markers, the park badge
//! and owner marker at the end of a run, and the owed-finish retry a `held` finish leaves
//! for `release`. It reaches Linear through the mockable [`Tracker`] seam, so that logic is
//! unit-tested with no network against the in-memory `MockTracker`.
//!
//! Work is only ever *claimed from a `claim_from` state*, team by team and state by state in
//! the order written, or re-claimed by the parked sweep from wherever a badged issue sits. A
//! state's issues are read in the team's manual order, which plays the part of a Trello
//! list's position, and only those the gate keeps: the `linear.issues` filters the `only_*`
//! settings and `skip_labels` name, and no open blocker ([`IntakeConfig::gate`]). A parked
//! issue is the sweep's alone, wherever it sits: one whose slots did not move it on is still
//! in the state it was claimed from, and the state scan passes it over.
//!
//! The kind's own comments — the watermark, an attempt note, the discuss backstop — are
//! posted once, when they are due; one Linear cannot take is said in one line and lost. A
//! slot reaches Linear itself, through the `linear.Workspace` it is passed
//! ([`IntakeConfig::workspace`]).
//!
//! The issue a won claim hands over is read whole first ([`Tracker::issue_full`]), so its
//! handle carries every field a workspace read's does, through the same builder
//! ([`IssueFields::of`]). Its key stays the claim-journal key ([`issue_key`]), which the
//! release after a restart recovers the claim comment from.
//!
//! Every marker text that crosses the tracker is trello's, byte for byte, with one
//! difference: `[afkd-ran]`'s `upto=` is in epoch **milliseconds**, since Linear stamps a
//! comment to the millisecond and a seconds watermark would deliver a comment posted at
//! `x.500` a second time. Every marker is read through [`unescape`], in case Linear hands
//! one back escaped.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::claim::{
    claim_renewal_text, claim_text, is_claim, unescape, won_claim, ClaimMarker, CLAIM_LIFETIME,
    CLAIM_SETTLE,
};
use crate::client::GRAPHQL_PATH;
use crate::common::{
    lock, write_whole, Clock, Diag, ScanBudget, ENV_API_URL, ENV_AUTHORIZATION, ENV_ISSUE,
    ENV_ISSUE_ID,
};
use crate::file::{files_linked_by, relink, task_file_name};
use crate::reads::issue_filter;
use crate::settings::{DiscussWith, IntakeConfig};
use crate::tracker::{
    state_named, Automation, Child, Comment, Issue, LinearError, Organization, State, Team, Tracker,
};
use crate::wire::{Facts, IssueFields, UnitOutcome, WireFile, WireUnit};
use crate::{PARK_FILE, TASK_DIR, TASK_FILE};

/// What every control marker opens with: each of the plugin's own, and the mark of any note a
/// config keeps on an issue, such as `[afkd-step state]`.
const AFKD_MARK: &str = "[afkd-";

/// Marker prefix on a failed-attempt comment.
const ATTEMPT_MARKER: &str = "[afkd-attempt]";

/// How long an owed finish is replayed, from when it first failed to land, before the issue
/// is returned to its state instead.
pub(crate) const RETRY_FOR: Duration = Duration::from_secs(60 * 60);

/// How much of a comment a log line quotes.
const QUOTE_MAX: usize = 80;

/// The bound on remembered undelivered finishes. Empty in the steady state — every
/// `release` drains its entry — so this only bites where afkd never asks.
const PENDING_MAX: usize = 64;

/// The most UTF-16 code units an attempt note's text runs to: trello's comment limit, kept
/// as a bound on how large a note a fault's sentence can make, since Linear documents none.
const COMMENT_MAX: usize = 16_384;

/// What an attempt note whose reason was cut to [`COMMENT_MAX`] ends with.
const CUT_MARK: &str = "… (cut; see run.log)";

/// Marker prefix on the durable high-water-mark comment posted at run end.
const RAN_MARKER: &str = "[afkd-ran]";

/// Marker prefix on the **park owner** comment: posted when a run parks an issue, naming the
/// configured service that parked it, so the parked sweep hands the issue back to that
/// service alone. Present only while the issue is parked — the re-claim deletes it.
const PARK_MARKER: &str = "[afkd-park]";

/// The label the kind adds when a run **parks** an issue awaiting a human reply, and takes
/// off again on the next claim. It also does the finding: the parked sweep asks Linear for
/// the issues carrying it.
const NEEDS_INFO_LABEL: &str = "Needs Info";

/// How many badged issues one beat considers, from a rotating cursor. A bound, not a limit
/// on how many issues may be parked: the cursor still reaches every one within a few beats.
const PARK_SCAN_MAX: usize = 16;

/// The categories of a workflow state an issue is done in: a blocker in one of them holds
/// nothing back. A canceled or duplicate blocker never completes, so waiting on it would
/// hold the issue forever.
const CLOSED_KINDS: &[&str] = &["completed", "canceled", "duplicate"];

/// The tag every success line wears, naming the vendor.
pub(crate) const ACTION_TAG: &str = "[linear]";

/// One issue taken on as a unit of work.
pub(crate) struct Unit {
    issue: Issue,
    /// Our claim comment id, to delete on lease release.
    claim_id: String,
    /// The full claim-read comment set (the read used to judge the claim). The brief renders
    /// the whole thread from this; the new/prior split and the delivery boundary are derived
    /// from it.
    comments: Vec<Comment>,
    /// The delivery boundary stamped onto this run's `[afkd-ran]` watermark: the newest
    /// comment time this run has accounted for. Fixed at the claim read, so a comment that
    /// arrives mid-run falls strictly after it and reaches the next run.
    delivered_upto: SystemTime,
    /// The ids afkd's own comments come back authored by ([`SelfIds`]).
    me: SelfIds,
    /// The configured team the issue was claimed in.
    team: Team,
    /// The `claim_from` state the issue returns to, when it is not the first team's first
    /// one; `None` for that one.
    source: Option<State>,
    /// The `claim_from` state the claim came from, always: what a park's marker records, and
    /// where a resume handed back unbuilt returns the issue to.
    claimed_from: State,
    /// The `Authorization` the run reaches Linear with, as of the claim.
    authorization: String,
}

impl Unit {
    /// The issue's identifier — the handle a log line names it by.
    pub(crate) fn identifier(&self) -> &str {
        &self.issue.identifier
    }

    /// The issue, as the claiming read saw it.
    pub(crate) fn issue(&self) -> &Issue {
        &self.issue
    }

    /// The ids afkd's own comments carry.
    pub(crate) fn me(&self) -> &SelfIds {
        &self.me
    }

    /// The claim-journal key afkd keeps this unit under ([`issue_key`]).
    pub(crate) fn key(&self) -> String {
        issue_key(
            &self.issue.id,
            &self.claim_id,
            self.source.as_ref().map(|s| s.id.as_str()),
        )
    }
}

/// A file the issue links, downloaded to be handed over in the task folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchedFile {
    /// Its name in the task folder.
    pub(crate) name: String,
    /// The Linear url it was linked at.
    pub(crate) url: String,
    /// Where it was written.
    pub(crate) path: PathBuf,
}

/// The author ids afkd's own comments come back under: the viewer's, and the one Linear
/// reported on a comment this plugin itself posted (its claim, or the park marker the sweep
/// finds), when that is another.
///
/// That an app's own comments are authored by its user — the viewer — is a guess: Linear
/// may name its bot actor instead. Keying on both covers either answer, so afkd never reads
/// its own words as a human's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelfIds(Vec<String>);

impl SelfIds {
    /// The viewer's id alone.
    pub(crate) fn viewer(id: String) -> Self {
        Self(vec![id])
    }

    /// These ids and `author`, when it is a new one and not empty.
    fn with(mut self, author: &str) -> Self {
        if !author.is_empty() && !self.contains(author) {
            self.0.push(author.to_string());
        }
        self
    }

    /// Whether `author` is one of them. An empty author — a comment Linear names no author
    /// for — is never afkd's by id.
    pub(crate) fn contains(&self, author: &str) -> bool {
        !author.is_empty() && self.0.iter().any(|id| id == author)
    }

    /// The viewer's id, the first: the wire unit's `self`.
    fn first(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }
}

/// One issue's finish that never reached Linear: what is still owed, so a later `release`
/// of the key finishes it rather than re-running the agent.
struct PendingFinish {
    /// The journal key the `release` arrives with ([`issue_key`]).
    key: String,
    /// The name of the state a give-up returns the issue to, for its line.
    returns_to: String,
    /// The issue itself: its title for the log lines, its id for every call.
    issue: Issue,
    /// The team the issue was claimed in, whose label the badge is.
    team: Team,
    /// The id of the `claim_from` state the issue was claimed from, which the owed
    /// [`PARK_MARKER`] records.
    from_state_id: String,
    /// Whether the [`NEEDS_INFO_LABEL`] **badge** a park owes is still unwritten. The badge is
    /// what the next beat's sweep re-finds the issue by, so a park whose label write failed
    /// is *not* delivered.
    park: bool,
    /// Whether the [`PARK_MARKER`] **owner marker** a park owes is still unposted. A badged
    /// issue naming no owner is anyone's, so a park that stopped there is not delivered
    /// either.
    park_marker: bool,
    /// The prior [`PARK_MARKER`] comments the owed marker's post still has to prune, trimmed
    /// to the ids Linear has not already dropped.
    park_priors: Vec<String>,
    /// Whether the claim comment is still on the issue, so the lease is still owed.
    release: bool,
    /// When the finish first failed to land: the start of its [`RETRY_FOR`].
    since: Instant,
}

impl PendingFinish {
    /// What of the finish is still owed, for the line that gives up on it.
    fn what(&self) -> String {
        [
            (self.park, "the park badge"),
            (self.park_marker, "the park owner marker"),
            (self.release, "the claim release"),
        ]
        .into_iter()
        .filter_map(|(owed, what)| owed.then_some(what))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// The `discuss_with` gate resolved for one poll: whether any author is allowed, and — when
/// not — the allow-list of user ids, self never among them.
struct DiscussGate {
    anyone: bool,
    allowed: HashSet<String>,
}

/// The intake gates' identities, resolved once per poll.
struct Gates {
    /// The viewer: the tail boundary's and the brief's self.
    me: SelfIds,
    discuss: Option<DiscussGate>,
}

/// The `claim_from` state a claim comes from, as a [`Unit`] keeps it.
struct Origin {
    /// The state itself, always.
    claimed_from: State,
    /// The state as the claim-journal key keeps it ([`LinearUnits::keyed`]).
    source: Option<State>,
}

/// One `claim_from` scan's context, shared by every candidate it considers.
struct Beat<'a> {
    gates: Gates,
    budget: &'a ScanBudget<'a>,
    diag: &'a dyn Diag,
    clock: &'a dyn Clock,
}

/// What considering one candidate decided.
enum Considered {
    /// It passed every gate and we won it. Boxed, as [`ClaimRound::Won`] is.
    Claimed(Box<Unit>),
    /// A gate passed it over, or a rival won it: the scan moves on.
    Passed,
    /// Too little of the call is left to post a claim: the scan stops, for the next beat.
    OutOfTime,
}

/// What one claim attempt on one candidate decided.
enum ClaimRound {
    /// We hold the sole live claim, and the unit is built from the very comment read that
    /// judged the race. Boxed because a bare `Unit` is several hundred bytes against an
    /// empty variant.
    Won(Box<Unit>),
    /// A rival's claim out-orders ours. Our claim comment is gone; the next candidate may be
    /// tried.
    Lost,
}

/// What the parked-issue sweep decided for the whole badged set.
enum ParkScan {
    /// A parked issue was answered and re-claimed; this is the beat's unit and `claim_from`
    /// is not read at all.
    Claimed(Box<Unit>),
    /// The scan ran past its budget: the beat ends idle, and the rest waits.
    Spent,
    /// Nothing parked, or nothing answered: fall through to the `claim_from` scan.
    Nothing,
}

/// Who this kind is, as `hello` says: on the tracker (`owner`, the per-process string the
/// claim comment carries) and in the config (`service`, plus `roster` — every service the
/// daemon runs, so a [`PARK_MARKER`] naming a service that is gone reads as orphaned rather
/// than as someone else's live work).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    /// This afkd process's claim owner, carried on the claim and watermark comments.
    pub(crate) owner: String,
    /// The configured service, instance suffix stripped.
    pub(crate) service: String,
    /// Every service the daemon runs.
    pub(crate) roster: Vec<String>,
}

/// What the check of the teams' pull request automations remembers for as long as the
/// service is armed.
#[derive(Default)]
struct AutomationCheck {
    /// Each state the service has been seen to drive, as its team's key and its name.
    driven: HashSet<(String, String)>,
    /// The ids of the rules already logged.
    logged: HashSet<String>,
}

/// The `issue` kind's vendor half: the tracker seam, the intake gates, the comment-lock
/// claim and the brief.
pub(crate) struct LinearUnits {
    tracker: Box<dyn Tracker>,
    /// The keys of the teams issues are claimed from, in the order written.
    team_keys: Vec<String>,
    /// Each team's id by its key, resolved on the first poll that needs it, and kept: a
    /// team's id never changes.
    team_ids: Mutex<BTreeMap<String, String>>,
    /// The workspace the credential reaches, read on the first poll and kept: what a claimed
    /// handle's `workspace` names, and what a read passed a claimed handle checks it against.
    organization: Mutex<Option<Organization>>,
    /// The GraphQL endpoint a run reaches Linear at.
    api_url: String,
    /// The `linear.Workspace` every slot is passed.
    workspace: Value,
    /// The workflow states new work is claimed from, by name, in the order written.
    claim_from: Vec<String>,
    /// The `IssueFilter` a state's scan asks Linear for, beside the team and the state: the
    /// gate ([`IntakeConfig::gate`]).
    gate: Value,
    skip_labels: Vec<String>,
    discuss_with: Option<DiscussWith>,
    settle: Duration,
    claim_lifetime: Duration,
    /// This process's claim owner identity.
    owner: String,
    /// The configured service: the name written onto a parked issue's [`PARK_MARKER`], and
    /// the one the parked sweep compares a marker against.
    service: String,
    /// Every service the daemon runs.
    roster: Vec<String>,
    /// Where the next beat's badged-issue sweep resumes, so a badged set larger than
    /// [`PARK_SCAN_MAX`] is covered across consecutive beats.
    park_cursor: Mutex<usize>,
    /// Finishes this process could not deliver, drained by
    /// [`release_stale`](Self::release_stale).
    pending: Mutex<Vec<PendingFinish>>,
    /// The states whose pull request automations have been checked, and the rules logged.
    automations: Mutex<AutomationCheck>,
    /// The current call's deadline, `None` between calls: the poll's scan reads it for its
    /// claim reserve.
    call_deadline: Mutex<Option<Instant>>,
}

impl LinearUnits {
    /// The vendor half for `cfg`, talking to Linear through `tracker`, as `id`.
    pub(crate) fn new(tracker: Box<dyn Tracker>, cfg: &IntakeConfig, id: Identity) -> Self {
        Self {
            tracker,
            team_keys: cfg.teams.clone(),
            team_ids: Mutex::new(BTreeMap::new()),
            organization: Mutex::new(None),
            api_url: format!("{}{GRAPHQL_PATH}", cfg.base_url),
            workspace: cfg.workspace(),
            claim_from: cfg.claim_from.clone(),
            gate: issue_filter(&cfg.gate),
            skip_labels: cfg.skip_labels.clone(),
            discuss_with: cfg.discuss_with.clone(),
            settle: CLAIM_SETTLE,
            claim_lifetime: CLAIM_LIFETIME,
            owner: id.owner,
            service: id.service,
            roster: id.roster,
            park_cursor: Mutex::new(0),
            pending: Mutex::new(Vec::new()),
            automations: Mutex::new(AutomationCheck::default()),
            call_deadline: Mutex::new(None),
        }
    }

    /// Post `text`, a comment of the kind's own, on `issue`, once: one Linear does not take
    /// is said in one line naming the issue and the comment, and lost. Whether it landed.
    fn post_note(&self, issue: &Issue, text: &str, diag: &dyn Diag) -> bool {
        match self.tracker.post_comment(&issue.id, text) {
            Ok(_) => true,
            Err(e) => {
                diag.err(&lost_line(
                    issue,
                    &format!("the comment {}", quoted(text)),
                    &e,
                ));
                false
            }
        }
    }

    /// Set (or, with `None`, clear) the current call's deadline: kept for the poll's claim
    /// reserve, and handed to the tracker, which clips every request to it.
    pub(crate) fn set_call_deadline(&self, deadline: Option<Instant>) {
        *lock(&self.call_deadline) = deadline;
        self.tracker.set_call_deadline(deadline);
    }

    /// The current call's deadline, `None` between calls.
    pub(crate) fn call_deadline(&self) -> Option<Instant> {
        *lock(&self.call_deadline)
    }

    /// The workspace the credential reaches, once a poll has read it.
    pub(crate) fn organization(&self) -> Option<Organization> {
        lock(&self.organization).clone()
    }

    /// The workspace the credential reaches, read once and kept.
    fn resolve_organization(&self) -> Result<Organization, LinearError> {
        let mut slot = lock(&self.organization);
        if let Some(organization) = &*slot {
            return Ok(organization.clone());
        }
        let organization = self.tracker.organization()?;
        *slot = Some(organization.clone());
        Ok(organization)
    }

    /// Log the pull request automations that move issues into a `claim_from` state of a
    /// configured team ([`Self::check_automations`]). It asks for no team: until a poll has
    /// resolved them all, it says nothing and is still to be done.
    pub(crate) fn check_claim_from(&self, diag: &dyn Diag) {
        let teams: Option<Vec<Team>> = {
            let ids = lock(&self.team_ids);
            self.team_keys
                .iter()
                .map(|key| {
                    Some(Team {
                        id: ids.get(key)?.clone(),
                        key: key.clone(),
                    })
                })
                .collect()
        };
        for team in teams.iter().flatten() {
            self.check_automations(team, &self.claim_from, diag);
        }
    }

    /// Log the pull request automations that move issues into the state named `state`, which
    /// a slot just moved an issue of the team keyed `team_key` to, in the workspace whose
    /// uuid is `organization_id`. A team the service does not claim from, or one of another
    /// workspace, is none of its own, and is not checked.
    pub(crate) fn check_moved_to(
        &self,
        organization_id: &str,
        team_key: &str,
        state: &str,
        diag: &dyn Diag,
    ) {
        if !self.team_keys.iter().any(|key| key == team_key) {
            return;
        }
        let team = self.resolve_organization().and_then(|organization| {
            if organization.id != organization_id {
                return Ok(None);
            }
            Ok(self.teams()?.into_iter().find(|team| team.key == team_key))
        });
        match team {
            Ok(Some(team)) => self.check_automations(&team, &[state.to_string()], diag),
            Ok(None) => {}
            Err(e) => diag.err(&unread_automations_line(team_key, &e)),
        }
    }

    /// Count `states` of `team` among those the service drives and, when one of them is new,
    /// read the team's pull request automations and log each one into a driven state that
    /// has not been logged yet. A read that fails is logged, and is not tried again for
    /// these states.
    fn check_automations(&self, team: &Team, states: &[String], diag: &dyn Diag) {
        let mut check = lock(&self.automations);
        let mut new = false;
        for state in states {
            new |= check.driven.insert((team.key.clone(), state.clone()));
        }
        if !new {
            return;
        }
        let automations = match self.tracker.automations(&team.id) {
            Ok(automations) => automations,
            Err(e) => {
                diag.err(&unread_automations_line(&team.key, &e));
                return;
            }
        };
        for automation in automations {
            let into = (team.key.clone(), automation.state.clone());
            if check.driven.contains(&into) && check.logged.insert(automation.id.clone()) {
                diag.err(&automation_line(&team.key, &automation));
            }
        }
    }

    /// The configured teams, in the order written, each id resolved from its key once and
    /// kept. A key no team has fails the poll naming it.
    fn teams(&self) -> Result<Vec<Team>, LinearError> {
        let mut ids = lock(&self.team_ids);
        self.team_keys
            .iter()
            .map(|key| {
                let id = match ids.get(key) {
                    Some(id) => id.clone(),
                    None => {
                        let id = self.tracker.resolve_team(key)?.id;
                        ids.insert(key.clone(), id.clone());
                        id
                    }
                };
                Ok(Team {
                    id,
                    key: key.clone(),
                })
            })
            .collect()
    }

    /// Every `claim_from` name resolved to its state in `team`, in the order named. A name
    /// the team lacks fails the poll naming both.
    fn sources(&self, team: &Team) -> Result<Vec<State>, LinearError> {
        let states = self.tracker.states(&team.id)?;
        self.claim_from
            .iter()
            .map(|name| state_named(&states, name, &team.key))
            .collect()
    }

    /// The state a claim keeps in its key: `state`, the `claim_from` state at `state_at` of
    /// the team at `team_at`, or `None` for the first team's first one, the key's default.
    fn keyed(team_at: usize, state_at: usize, state: &State) -> Option<State> {
        (team_at > 0 || state_at > 0).then(|| state.clone())
    }

    /// The configured team whose workflow holds the state `state_id`, read team by team.
    fn team_of_state(&self, state_id: &str) -> Result<Team, LinearError> {
        for team in self.teams()? {
            if self
                .tracker
                .states(&team.id)?
                .iter()
                .any(|s| s.id == state_id)
            {
                return Ok(team);
            }
        }
        Err(LinearError::NoSuch {
            stage: "resolve state",
            what: format!("workflow state {state_id} in the teams this service claims from"),
        })
    }

    /// The intake gates' identities for one poll: the viewer, and the `discuss_with`
    /// allow-list, self removed from it. An unset gate resolves nothing but the viewer, which
    /// the claim itself needs.
    fn resolve_gates(&self) -> Result<Gates, LinearError> {
        let me = SelfIds::viewer(self.tracker.viewer()?);
        let discuss = match &self.discuss_with {
            None => None,
            Some(DiscussWith::Anyone) => Some(DiscussGate {
                anyone: true,
                allowed: HashSet::new(),
            }),
            Some(DiscussWith::Members(refs)) => {
                let mut allowed = HashSet::new();
                for who in refs {
                    allowed.insert(self.tracker.resolve_user(who)?);
                }
                // Self is never an allowed author, however it was named: afkd must not
                // answer itself.
                allowed.retain(|id| !me.contains(id));
                Some(DiscussGate {
                    anyone: false,
                    allowed,
                })
            }
        };
        Ok(Gates { me, discuss })
    }

    /// The parked-issue sweep, run **ahead of** the `claim_from` scan on every beat: ask
    /// Linear which of each team's issues carry [`NEEDS_INFO_LABEL`], and re-claim the first
    /// one a human has answered — wherever it sits.
    ///
    /// The reply test is the feedback delta ([`feedback_comments`]), so afkd's own comments
    /// cannot re-arm an issue, and neither can comments a run already answered. Two gates are
    /// re-applied: `skip_labels`, a human's live veto, and blocked-by, since a blocker added
    /// while the issue was parked holds it back as one there at the first claim would.
    ///
    /// An issue's [`PARK_MARKER`] names who parked it, and only that service resumes it; an
    /// issue naming a service off the roster is an orphan, taken over with one narrated line
    /// by a service claiming from the state the marker records, and passed over in silence by
    /// every other — a marker that records none is resumed by its own parker alone.
    fn scan_parked(
        &self,
        teams: &[Team],
        diag: &dyn Diag,
        clock: &dyn Clock,
        budget: &ScanBudget,
    ) -> Result<ParkScan, LinearError> {
        let mut badged = Vec::new();
        for (at, team) in teams.iter().enumerate() {
            let parked = self.tracker.parked_issues(&team.id, NEEDS_INFO_LABEL)?;
            badged.extend(parked.into_iter().map(|issue| (at, issue)));
        }
        if badged.is_empty() {
            return Ok(ParkScan::Nothing);
        }
        // The viewer, read only once something is badged, which keeps the idle beat at one
        // request a team.
        let viewer = SelfIds::viewer(self.tracker.viewer()?);
        let take = badged.len().min(PARK_SCAN_MAX);
        let start = {
            let mut cursor = lock(&self.park_cursor);
            let start = *cursor % badged.len();
            *cursor = start + take;
            start
        };
        // Each team's `claim_from` states, resolved once an issue of it is about to be taken.
        let mut sources = BTreeMap::new();
        for step in 0..take {
            if budget.spent() {
                return Ok(ParkScan::Spent);
            }
            let (team_at, issue) = &badged[(start + step) % badged.len()];
            if self.skip_labels.iter().any(|l| issue.labels.contains(l)) || blocked(issue) {
                continue;
            }
            let comments = match self.tracker.issue_comments(&issue.id) {
                Ok(comments) => comments,
                // One issue's read failing is not the poll failing: it stays badged and is
                // retried on a later beat.
                Err(e) => {
                    diag.err(&e);
                    continue;
                }
            };
            // The park marker is the plugin's own post, so its author is afkd's too.
            let me = park_authors(&comments).fold(viewer.clone(), SelfIds::with);
            // Someone already has this issue in hand.
            if has_live_claim(&comments, self.claim_lifetime) {
                continue;
            }
            // Nobody has answered yet: leave it alone.
            if feedback_comments(&comments, &me).is_empty() {
                continue;
            }
            // Theirs, and they are still here: sweep past it, silently.
            if self.parked_elsewhere(&comments) {
                continue;
            }
            let team = &teams[*team_at];
            let from = park_from(&comments);
            // One whose parker the config no longer runs is taken over only by a service
            // claiming from the state it was parked from; any other passes it over.
            let orphan = match park_owner(&comments) {
                Some(owner) if instance_base(&owner).unwrap_or(&owner) != self.service => {
                    let states = self.team_sources(*team_at, team, &mut sources)?;
                    if !from
                        .as_deref()
                        .is_some_and(|id| states.iter().any(|state| state.id == id))
                    {
                        continue;
                    }
                    Some(owner)
                }
                _ => None,
            };
            let origin = self.sweep_source(*team_at, team, issue, from.as_deref(), &mut sources)?;
            if budget.claim_reserve_short() {
                return Ok(ParkScan::Spent);
            }
            if let Some(owner) = orphan {
                diag.narrate(&orphan_line(issue, instance_base(&owner).unwrap_or(&owner)));
            }
            match self.attempt_claim(team, issue.clone(), &origin, &me, diag, clock)? {
                ClaimRound::Won(unit) => return Ok(ParkScan::Claimed(unit)),
                ClaimRound::Lost => continue,
            }
        }
        Ok(ParkScan::Nothing)
    }

    /// The `claim_from` states of `team`, the team at `team_at`, resolved once a beat: read
    /// through `sources`, the beat's cache.
    fn team_sources<'a>(
        &self,
        team_at: usize,
        team: &Team,
        sources: &'a mut BTreeMap<usize, Vec<State>>,
    ) -> Result<&'a [State], LinearError> {
        if let Entry::Vacant(vacant) = sources.entry(team_at) {
            vacant.insert(self.sources(team)?);
        }
        Ok(&sources[&team_at])
    }

    /// The `claim_from` state an issue the sweep claims in `team`, the team at `team_at`,
    /// came from, and as its key keeps it ([`Self::keyed`]): the state `from`, the one its
    /// park marker names, when that is one of them, else the state it sits in when that is,
    /// else the team's first.
    fn sweep_source(
        &self,
        team_at: usize,
        team: &Team,
        issue: &Issue,
        from: Option<&str>,
        sources: &mut BTreeMap<usize, Vec<State>>,
    ) -> Result<Origin, LinearError> {
        let states = self.team_sources(team_at, team, sources)?;
        let position = |id: &str| states.iter().position(|state| state.id == id);
        let at = from
            .and_then(position)
            .or_else(|| position(&issue.state.id))
            .unwrap_or(0);
        let state = states.get(at).ok_or_else(|| LinearError::NoSuch {
            stage: "resolve state",
            what: format!("a claim_from state in team {}", team.key),
        })?;
        Ok(Origin {
            claimed_from: state.clone(),
            source: Self::keyed(team_at, at, state),
        })
    }

    /// Whether a parked issue is **another live service's**: its newest [`PARK_MARKER`]
    /// names a configured service this daemon runs that is not us.
    fn parked_elsewhere(&self, comments: &[Comment]) -> bool {
        let Some(owner) = park_owner(comments) else {
            return false;
        };
        let owner = instance_base(&owner).unwrap_or(&owner).to_string();
        owner != self.service && self.roster.contains(&owner)
    }

    /// Claim the next issue via the comment lock: the parked sweep first, then each team in
    /// the order named, and in it the `claim_from` states in the order named, and in each the
    /// first issue, in manual order, the gate keeps that passes every check left and wins its
    /// claim race. Every team and every name resolves before any state is read, so a name a
    /// team lacks fails the poll even while an earlier state holds work.
    ///
    /// Linear applies the gate ([`IntakeConfig::gate`]) to the state's read itself. The checks
    /// left run cheapest first, strictly before the claim comment is posted, so a skipped
    /// issue is never commented on: the skipped labels, blocked-by and the park badge off the
    /// state read, then off the issue's comments a live claim and the `discuss_with` tail. A
    /// badged issue is the parked sweep's alone.
    ///
    /// The whole scan runs under [`ScanBudget`]: past it, the beat ends idle and the rest
    /// waits for the next poll; so it does, before a claim is posted, once less than the
    /// claim reserve of the call's budget is left. A claim already under way always
    /// finishes.
    pub(crate) fn try_claim_next(
        &self,
        diag: &dyn Diag,
        clock: &dyn Clock,
    ) -> Result<Option<Unit>, LinearError> {
        let budget = ScanBudget::start(clock, diag, *lock(&self.call_deadline));
        self.resolve_organization()?;
        let teams = self.teams()?;
        match self.scan_parked(&teams, diag, clock, &budget)? {
            ParkScan::Claimed(unit) => return Ok(Some(*unit)),
            ParkScan::Spent => return Ok(None),
            ParkScan::Nothing => {}
        }
        let sources = teams
            .iter()
            .map(|team| self.sources(team))
            .collect::<Result<Vec<_>, _>>()?;
        let beat = Beat {
            gates: self.resolve_gates()?,
            budget: &budget,
            diag,
            clock,
        };
        for (team_at, (team, states)) in teams.iter().zip(&sources).enumerate() {
            for (state_at, source) in states.iter().enumerate() {
                let origin = Origin {
                    claimed_from: source.clone(),
                    source: Self::keyed(team_at, state_at, source),
                };
                let mut after: Option<String> = None;
                loop {
                    if budget.spent() {
                        return Ok(None);
                    }
                    let page = self.tracker.issues_in_state(
                        &team.id,
                        &source.id,
                        &self.gate,
                        after.as_deref(),
                    )?;
                    for issue in page.items {
                        if budget.spent() {
                            return Ok(None);
                        }
                        match self.consider(&beat, team, issue, &origin)? {
                            Considered::Claimed(unit) => return Ok(Some(*unit)),
                            Considered::Passed => {}
                            Considered::OutOfTime => return Ok(None),
                        }
                    }
                    match page.next {
                        Some(next) => after = Some(next),
                        None => break,
                    }
                }
            }
        }
        Ok(None)
    }

    /// Run one candidate of `team` through the checks the gate leaves and, when it passes
    /// them all, race for it.
    fn consider(
        &self,
        beat: &Beat,
        team: &Team,
        issue: Issue,
        origin: &Origin,
    ) -> Result<Considered, LinearError> {
        let gates = &beat.gates;
        if self.skip_labels.iter().any(|l| issue.labels.contains(l)) {
            return Ok(Considered::Passed);
        }
        if blocked(&issue) {
            return Ok(Considered::Passed);
        }
        // Parked: the sweep re-claims it once a human answers, wherever it sits. A parked
        // issue no slot moved on still sits in the state it was claimed from, so claiming it
        // here would run it again unanswered.
        if issue.labels.iter().any(|l| l == NEEDS_INFO_LABEL) {
            return Ok(Considered::Passed);
        }
        let comments = self.tracker.issue_comments(&issue.id)?;
        // Someone holds this issue's lease: step over it.
        if has_live_claim(&comments, self.claim_lifetime) {
            return Ok(Considered::Passed);
        }
        if let Some(gate) = &gates.discuss {
            if !discuss_tail_passes(&comments, &gates.me, gate) {
                return Ok(Considered::Passed);
            }
        }
        // The gates' own reads may have spent the reserve: post nothing this late.
        if beat.budget.claim_reserve_short() {
            return Ok(Considered::OutOfTime);
        }
        let round = self.attempt_claim(team, issue, origin, &gates.me, beat.diag, beat.clock)?;
        Ok(match round {
            ClaimRound::Won(unit) => Considered::Claimed(unit),
            ClaimRound::Lost => Considered::Passed,
        })
    }

    /// Race one candidate for the comment lock: post a claim, settle so a rival's earlier
    /// claim has time to be seen, re-read the thread, and win only as the single earliest
    /// still-live claim ([`won_claim`]). A won issue is read again whole, so the unit carries
    /// every field of its handle.
    ///
    /// The win narrates **here**, and takes the park badge and owner marker off an issue
    /// that carried them. A failed re-read, of the thread or of the issue, is a tracker fault,
    /// not a lost round: our claim is released and the error propagates.
    fn attempt_claim(
        &self,
        team: &Team,
        issue: Issue,
        origin: &Origin,
        me: &SelfIds,
        diag: &dyn Diag,
        clock: &dyn Clock,
    ) -> Result<ClaimRound, LinearError> {
        let claim = self
            .tracker
            .post_comment(&issue.id, &claim_text(&self.owner))?;
        // The claim is one afkd posted, so its author, whoever Linear says that is, is afkd.
        let me = me.clone().with(&claim.author);
        clock.sleep(self.settle);
        let mut comments = match self.tracker.issue_comments(&issue.id) {
            Ok(c) => c,
            Err(e) => {
                self.drop_claim(&claim.id, diag);
                return Err(e);
            }
        };
        if !won_claim(&claim_markers(&comments), &claim.id, self.claim_lifetime) {
            self.drop_claim(&claim.id, diag);
            return Ok(ClaimRound::Lost);
        }
        let issue = match self.tracker.issue_full(&issue.id) {
            Ok(issue) => issue,
            Err(e) => {
                self.drop_claim(&claim.id, diag);
                return Err(e);
            }
        };
        // The run's credential, read now: an app's token is the one the claim just used.
        let authorization = match self.tracker.authorization() {
            Ok(authorization) => authorization,
            Err(e) => {
                self.drop_claim(&claim.id, diag);
                return Err(e);
            }
        };
        diag.narrate(&claimed_line(&issue));
        // The issue is being worked, so it is no longer waiting on anyone: take the badge
        // off, and the owner marker with it. Best-effort: the claim is won either way.
        if issue.labels.iter().any(|l| l == NEEDS_INFO_LABEL) {
            if let Err(e) = self
                .tracker
                .remove_label(&team.id, &issue.id, NEEDS_INFO_LABEL)
            {
                diag.err(&e);
            }
            let mut removed = Vec::new();
            for prior in comments.iter().filter(|c| is_park(&c.text)) {
                match self.tracker.delete_comment(&prior.id) {
                    Ok(()) => removed.push(prior.id.clone()),
                    Err(e) => diag.err(&e),
                }
            }
            // Keep the snapshot honest: `finish`'s park prune walks it, and a marker left in
            // it after Linear dropped it would be deleted a second time.
            comments.retain(|c| !removed.contains(&c.id));
        }
        let feedback = feedback_comments(&comments, &me);
        let delivered = delivered_upto(&comments, &me, &feedback);
        Ok(ClaimRound::Won(Box::new(Unit {
            issue,
            claim_id: claim.id,
            comments,
            delivered_upto: delivered,
            me,
            team: team.clone(),
            source: origin.source.clone(),
            claimed_from: origin.claimed_from.clone(),
            authorization,
        })))
    }

    /// Release a claim comment this poll posted but will not keep. Best-effort but not
    /// silent.
    fn drop_claim(&self, claim_id: &str, diag: &dyn Diag) {
        if let Err(e) = self.tracker.delete_comment(claim_id) {
            diag.err(&e);
        }
    }

    /// On the `discuss_with` path, guarantee afkd is the last speaker after a turn: re-read
    /// the issue's comments and, if no comment authored by afkd this turn is new, post one
    /// backstop comment. If the re-read fails, post anyway — a rare redundant comment beats
    /// the re-fire loop.
    fn post_backstop_if_silent(
        &self,
        unit: &Unit,
        outcome: UnitOutcome,
        facts: &Facts,
        diag: &dyn Diag,
    ) {
        let spoke = match self.tracker.issue_comments(&unit.issue.id) {
            Ok(after) => {
                let before: HashSet<&str> = unit.comments.iter().map(|c| c.id.as_str()).collect();
                after
                    .iter()
                    .any(|c| unit.me.contains(&c.author) && !before.contains(c.id.as_str()))
            }
            Err(e) => {
                diag.err(&e);
                false
            }
        };
        if !spoke {
            self.post_note(&unit.issue, &backstop_text(outcome, facts), diag);
        }
    }

    /// Remember a finish this process could not deliver, for
    /// [`release_stale`](Self::release_stale) to replay. Past [`PENDING_MAX`] the oldest goes.
    fn remember_pending(&self, owed: PendingFinish) {
        let mut pending = lock(&self.pending);
        pending.push(owed);
        if pending.len() > PENDING_MAX {
            pending.remove(0);
        }
    }

    /// Take the outstanding finish recorded for `key`, if any.
    fn take_pending(&self, key: &str) -> Option<PendingFinish> {
        let mut pending = lock(&self.pending);
        let at = pending.iter().position(|p| p.key == key)?;
        Some(pending.remove(at))
    }

    /// One beat's attempt at an owed finish: the park badge, then the owner marker, then the
    /// lease release — `finish`'s order, so a partial delivery resumes rather than restarts.
    /// `Some(true)` when everything landed, `Some(false)` when something is still owed and
    /// kept for the next beat, and `None` once Linear has refused what is owed, or not taken
    /// it for [`RETRY_FOR`] — the entry is dropped and the caller falls through to the
    /// crash-victim reversal.
    ///
    /// A claim Linear says is already gone is released: a release whose reply was lost may
    /// well have landed.
    fn retry_pending(
        &self,
        mut owed: PendingFinish,
        claim_id: &str,
        now: Instant,
        diag: &dyn Diag,
    ) -> Option<bool> {
        let mut failed: Option<LinearError> = None;
        let mut fail = |e: LinearError| {
            diag.err(&e);
            failed = Some(e);
        };
        if owed.park {
            match self
                .tracker
                .add_label(&owed.team.id, &owed.issue.id, NEEDS_INFO_LABEL)
            {
                Ok(()) => {
                    diag.narrate(&parked_line(&owed.issue));
                    owed.park = false;
                }
                Err(e) => fail(e),
            }
        }
        if owed.park_marker {
            match self.tracker.post_comment(
                &owed.issue.id,
                &park_text(&self.service, &owed.from_state_id),
            ) {
                Ok(_) => {
                    owed.park_marker = false;
                    self.prune_park_priors(&mut owed.park_priors, diag);
                }
                Err(e) => fail(e),
            }
        }
        let owed_before_release = owed.park || owed.park_marker;
        if !owed_before_release && owed.release {
            match self.tracker.delete_comment(claim_id) {
                Ok(()) | Err(LinearError::NotFound { .. }) => {
                    diag.narrate(&released_line(&owed.issue));
                    owed.release = false;
                }
                Err(e) => fail(e),
            }
        }
        if !owed_before_release && !owed.release {
            return Some(true);
        }
        let refused = failed.as_ref().is_some_and(|e| !e.transient());
        if refused || now >= owed.since + RETRY_FOR {
            let why = failed.map_or_else(String::new, |e| format!(" — {e}"));
            diag.err(&format_args!(
                "giving up on the finish for {} after {}: {} still owed{why}; returning it to \
                 \"{}\"",
                issue_words(&owed.issue),
                span(now.saturating_duration_since(owed.since)),
                owed.what(),
                owed.returns_to
            ));
            return None;
        }
        self.remember_pending(owed);
        Some(false)
    }

    /// Delete the prior watermarks a landed one supersedes. Best-effort, each failure said and
    /// dropped: the newest watermark is the one a run reads, and it has landed.
    fn prune(&self, priors: &[String], diag: &dyn Diag) {
        for prior in priors {
            if let Err(e) = self.tracker.delete_comment(prior) {
                diag.err(&e);
            }
        }
    }

    /// Delete the prior [`PARK_MARKER`] comments a just-posted marker supersedes, leaving in
    /// `priors` exactly the ids Linear still carries. Best-effort: [`park_owner`] reads the
    /// newest, and the fresh one always is.
    fn prune_park_priors(&self, priors: &mut Vec<String>, diag: &dyn Diag) {
        priors.retain(|id| match self.tracker.delete_comment(id) {
            Ok(()) => false,
            Err(e) => {
                diag.err(&e);
                true
            }
        });
    }

    /// Finish, or reverse, a claim named by a whole journal key — the `release` call.
    ///
    /// **The finish is still owed** (a `held` finish): replay it. **Otherwise it is a crash
    /// victim**, a unit whose `on_claim` failed, or a key the reaper found: prune the
    /// `[afkd-claim]` comment and move the issue back to the **bottom** of the state it was
    /// claimed from — the first team's first `claim_from` state for a key that names none —
    /// so a repeatedly-crashing issue cannot starve the queue head. Best-effort: a tracker failure
    /// is diagnosed and the key still released. A unit a stop handed back goes through
    /// [`Self::hand_back`] instead.
    ///
    /// `None` for a key with no `#`, which names nothing releasable.
    pub(crate) fn release_stale(&self, key: &str, now: Instant, diag: &dyn Diag) -> Option<bool> {
        let (issue_id, claim_id, state_id) = split_issue_key(key)?;
        if let Some(owed) = self.take_pending(key) {
            if let Some(verdict) = self.retry_pending(owed, claim_id, now, diag) {
                return Some(verdict);
            }
        }
        self.prune_claim(claim_id, diag);
        let moved = (|| {
            let (team, state_id) = match state_id {
                Some(state_id) => (self.team_of_state(state_id)?, state_id.to_string()),
                None => {
                    let Some(team) = self.teams()?.into_iter().next() else {
                        return Ok(());
                    };
                    let Some(first) = self.sources(&team)?.into_iter().next() else {
                        return Ok(());
                    };
                    (team, first.id)
                }
            };
            self.tracker.move_to_bottom(&team.id, issue_id, &state_id)
        })();
        if let Err(e) = moved {
            diag.err(&e);
        }
        Some(true)
    }

    /// Give back a claim afkd handed back before its run started — the `release` call marked
    /// `handed_back`: prune the `[afkd-claim]` comment and leave the issue where it is. The
    /// claim never moved it, and nothing ran on it, so it keeps its place at the head of its
    /// state. A resumed issue that sat elsewhere than the state it was claimed from (parked
    /// In Progress) is not kept in place: it goes to the bottom of that state. Best-effort,
    /// as [`Self::release_stale`].
    pub(crate) fn hand_back(&self, unit: &Unit, diag: &dyn Diag) {
        self.prune_claim(&unit.claim_id, diag);
        if unit.issue.state.id != unit.claimed_from.id {
            if let Err(e) =
                self.tracker
                    .move_to_bottom(&unit.team.id, &unit.issue.id, &unit.claimed_from.id)
            {
                diag.err(&e);
            }
        }
    }

    /// Delete a claim's `[afkd-claim]` comment, diagnosing a failure.
    fn prune_claim(&self, claim_id: &str, diag: &dyn Diag) {
        if let Err(e) = self.tracker.delete_comment(claim_id) {
            diag.err(&e);
        }
    }

    /// Keep this issue's claim comment alive for as long as afkd's fire holds it.
    /// Best-effort: a failed edit is diagnosed, and the next renewal is minutes away.
    pub(crate) fn renew(&self, unit: &Unit, renewal: u64, diag: &dyn Diag) {
        if let Err(e) = self
            .tracker
            .edit_comment(&unit.claim_id, &claim_renewal_text(&self.owner, renewal))
        {
            diag.err(&e);
        }
    }

    /// The unit as it crosses the wire in a `poll` reply:
    ///
    /// - `id`: the sanitized identifier (the run-name component);
    /// - `key`: the claim-journal key ([`issue_key`]);
    /// - `fields`: the handle's fields, as the read after the won claim saw the issue
    ///   ([`IssueFields::of`]);
    /// - `thread`: the issue's uuid, stable across every claim and every move of team;
    /// - `seen`: the claim-read comment ids, which the brief already carries;
    /// - `self`: the viewer's id;
    /// - `env`: the endpoint, the credential, and the issue's id and identifier;
    /// - `args`: the `linear.Workspace` every slot is passed, as `workspace`;
    /// - `files`: the brief, unframed — afkd frames `task/README.md` itself — with each link to
    ///   a file in `fetched` written as its name, then each of those files, which afkd copies
    ///   in from where [`fetch_files`](Self::fetch_files) wrote it.
    pub(crate) fn wire_unit(&self, unit: &Unit, fetched: &[FetchedFile]) -> WireUnit {
        let issue = &unit.issue;
        let brief = relink(&brief_text(issue, &unit.comments, &unit.me), &|url| {
            fetched
                .iter()
                .find(|file| file.url == url)
                .map(|file| file.name.clone())
        });
        let files = std::iter::once(WireFile::text(TASK_FILE, brief))
            .chain(fetched.iter().map(|file| {
                WireFile::from_path(
                    format!("{TASK_DIR}/{}", file.name),
                    file.path.to_string_lossy(),
                )
            }))
            .collect();
        WireUnit {
            id: sanitize(&issue.identifier),
            key: unit.key(),
            fields: IssueFields::of(
                issue,
                &self
                    .organization()
                    .map(|organization| organization.url_key)
                    .unwrap_or_default(),
            ),
            thread: issue.id.clone(),
            seen: unit.comments.iter().map(|c| c.id.clone()).collect(),
            me: unit.me.first().to_string(),
            env: BTreeMap::from([
                (ENV_API_URL.to_string(), self.api_url.clone()),
                (ENV_AUTHORIZATION.to_string(), unit.authorization.clone()),
                (ENV_ISSUE_ID.to_string(), issue.id.clone()),
                (ENV_ISSUE.to_string(), issue.identifier.clone()),
            ]),
            args: Map::from_iter([("workspace".to_string(), self.workspace.clone())]),
            files,
        }
    }

    /// Download every file Linear hosts that the issue's description and the comments its
    /// claim read ([`files_linked_by`]) link into a fresh `dir`, each under the call's
    /// deadline, and return what landed: the name, the url and the path of each. A file that
    /// cannot be downloaded or written is said, with the issue, its url and why, and left out:
    /// the brief keeps its Linear url for the agent to fetch with `download_file`.
    pub(crate) fn fetch_files(&self, unit: &Unit, dir: &Path, diag: &dyn Diag) -> Vec<FetchedFile> {
        let issue = &unit.issue;
        let links = files_linked_by(&issue.description, &unit.comments, &|url| {
            self.tracker.is_linear_file(url)
        });
        // Whatever a crashed child left under this key is not this claim's.
        let _ = std::fs::remove_dir_all(dir);
        if links.is_empty() {
            return Vec::new();
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            diag.err(&format!(
                "{}: no file it links is downloaded, {} cannot be made — {e}",
                issue_words(issue),
                dir.display()
            ));
            return Vec::new();
        }
        let mut fetched: Vec<FetchedFile> = Vec::new();
        for (text, url) in links {
            let names: Vec<String> = fetched.iter().map(|file| file.name.clone()).collect();
            let name = task_file_name(&text, &url, &names);
            let path = dir.join(&name);
            let written = self
                .tracker
                .download(&url)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    write_whole(&path, &bytes, 0o600)
                        .map_err(|e| format!("{} cannot be written — {e}", path.display()))
                });
            match written {
                Ok(()) => fetched.push(FetchedFile { name, url, path }),
                Err(e) => diag.err(&format!(
                    "{}: the file at {url} is not downloaded, and stays a Linear link in the \
                     brief — {e}",
                    issue_words(issue)
                )),
            }
        }
        fetched
    }

    /// The clarification gate's read: a [`PARK_FILE`] marker under the attempt's scratch
    /// root means the agent asked for human input, so the attempt **parks** the issue. The
    /// marker overrides afkd's own verdict.
    pub(crate) fn classify(scratch: &Path, verdict: UnitOutcome) -> UnitOutcome {
        if scratch.join(PARK_FILE).is_file() {
            return UnitOutcome::Park;
        }
        verdict
    }

    /// A faulting attempt leaves a marked comment on the issue, so the budget spent on it is
    /// legible from Linear itself. afkd sends the fault's sentence; with none there is
    /// nothing to mark. One Linear does not take is said and lost.
    pub(crate) fn attempt_failed(
        &self,
        unit: &Unit,
        n: u32,
        max: u32,
        reason: Option<&str>,
        diag: &dyn Diag,
    ) {
        let Some(reason) = reason else {
            return;
        };
        self.post_note(&unit.issue, &attempt_text(n, max, reason), diag);
    }

    /// Every comment on the unit's issue, for afkd's mid-run watch.
    pub(crate) fn comments(&self, unit: &Unit) -> Result<Vec<Comment>, LinearError> {
        self.tracker.issue_comments(&unit.issue.id)
    }

    /// The end of a unit's run: either the durable `[afkd-ran]` watermark (the default path)
    /// or the last-speaker backstop (the `discuss_with` path), and the lease release last of
    /// all. A park adds the [`NEEDS_INFO_LABEL`] badge first, and the [`PARK_MARKER`] naming
    /// this service after the branch and **before** the release, so the issue is never
    /// badged, unclaimed and ownerless at once.
    ///
    /// Returns whether the finish was delivered. Anything short of "the badge and owner
    /// marker are up, and the claim comment is gone" is remembered, and a later `release` of
    /// the key finishes it. The watermark or backstop is not part of that: one Linear does
    /// not take is said and lost, and the next run's brief reads the comments it would have
    /// marked delivered as new.
    pub(crate) fn finish(
        &self,
        unit: &Unit,
        outcome: UnitOutcome,
        facts: &Facts,
        clock: &dyn Clock,
        diag: &dyn Diag,
    ) -> bool {
        let issue = &unit.issue;
        let mut park_owed = matches!(outcome, UnitOutcome::Park);
        if park_owed {
            match self
                .tracker
                .add_label(&unit.team.id, &issue.id, NEEDS_INFO_LABEL)
            {
                Ok(()) => {
                    diag.narrate(&parked_line(issue));
                    park_owed = false;
                }
                Err(e) => diag.err(&e),
            }
        }
        match &self.discuss_with {
            // Default path: post the durable high-water mark carrying `delivered_upto`, then
            // prune the priors out of the claim-read snapshot, once it has landed.
            None => {
                let priors: Vec<String> = unit
                    .comments
                    .iter()
                    .filter(|c| is_ran(&c.text))
                    .map(|c| c.id.clone())
                    .collect();
                if self.post_note(issue, &ran_text(&self.owner, unit.delivered_upto), diag) {
                    self.prune(&priors, diag);
                }
            }
            // Grooming path: afkd's own last comment IS the tail boundary, so the backstop
            // guarantees afkd is the last speaker.
            Some(_) => self.post_backstop_if_silent(unit, outcome, facts, diag),
        }
        // The park owner marker: AFTER the watermark/backstop branch (posted before it, it
        // would count as afkd speaking and suppress the backstop) and BEFORE the release (a
        // badged issue naming no owner is anyone's).
        let mut marker_owed = matches!(outcome, UnitOutcome::Park);
        let mut park_priors: Vec<String> = if marker_owed {
            unit.comments
                .iter()
                .filter(|c| is_park(&c.text))
                .map(|c| c.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        if marker_owed {
            match self
                .tracker
                .post_comment(&issue.id, &park_text(&self.service, &unit.claimed_from.id))
            {
                Ok(_) => {
                    marker_owed = false;
                    self.prune_park_priors(&mut park_priors, diag);
                }
                Err(e) => diag.err(&e),
            }
        }
        let mut release_owed = true;
        if !park_owed && !marker_owed {
            match self.tracker.delete_comment(&unit.claim_id) {
                Ok(()) => {
                    diag.narrate(&released_line(issue));
                    release_owed = false;
                }
                Err(e) => diag.err(&e),
            }
        }
        if release_owed {
            self.remember_pending(PendingFinish {
                key: unit.key(),
                returns_to: unit.source.as_ref().map_or_else(
                    || self.claim_from.first().cloned().unwrap_or_default(),
                    |source| source.name.clone(),
                ),
                issue: issue.clone(),
                team: unit.team.clone(),
                from_state_id: unit.claimed_from.id.clone(),
                park: park_owed,
                park_marker: marker_owed,
                park_priors,
                release: true,
                since: clock.now(),
            });
        }
        !release_owed
    }
}

/// Reduce an identifier to a slug safe for a run name. An identifier is `ENG-123` already,
/// so this only ever bites on a team key Linear let through with another character.
fn sanitize(id: &str) -> String {
    let slug: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if slug.is_empty() {
        "issue".to_string()
    } else {
        slug
    }
}

// --- Pure helpers (no seam): claim/marker logic, task text, the brief.

/// Whether an issue is held back by a blocker not yet done: one whose state is in none of
/// the [`CLOSED_KINDS`].
fn blocked(issue: &Issue) -> bool {
    issue
        .blockers
        .iter()
        .any(|b| !CLOSED_KINDS.contains(&b.state_kind.as_str()))
}

/// The base name of an instance copy — `afkd::develop+1` is `afkd::develop` — or `None`
/// for a name that is not instance-shaped: the suffix is read off the **last** `+`, both
/// halves must be non-empty, and the tail must be all ASCII digits.
fn instance_base(name: &str) -> Option<&str> {
    let (base, digits) = name.rsplit_once('+')?;
    let shaped =
        !base.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    shaped.then_some(base)
}

/// The claim-journal key for an issue's in-flight claim: the issue's uuid (the put-back
/// subject at reap), the claim comment's uuid (the prune target) and, for an issue claimed
/// from any `claim_from` state but the first team's first, that state's id (where the
/// reversal returns it), joined by `#`.
fn issue_key(issue_id: &str, claim_id: &str, state_id: Option<&str>) -> String {
    match state_id {
        Some(state_id) => format!("{issue_id}#{claim_id}#{state_id}"),
        None => format!("{issue_id}#{claim_id}"),
    }
}

/// Split an [`issue_key`] back into its `(issue_id, claim_id, state_id)`. `None` if the key
/// carries no `#`. A uuid holds no `#`, and an empty state part names no state.
fn split_issue_key(key: &str) -> Option<(&str, &str, Option<&str>)> {
    let (issue_id, rest) = key.split_once('#')?;
    Some(match rest.split_once('#') {
        Some((claim_id, state_id)) => {
            (issue_id, claim_id, Some(state_id).filter(|s| !s.is_empty()))
        }
        None => (issue_id, rest, None),
    })
}

/// Map an issue's comments into the view the claim decision reads. The whole list is
/// handed over, unfiltered, because the marker predicate lives inside the decision.
fn claim_markers(comments: &[Comment]) -> Vec<ClaimMarker> {
    comments
        .iter()
        .map(|c| ClaimMarker {
            id: c.id.clone(),
            posted_at: c.posted_at,
            renewed_at: c.renewed_at,
            text: c.text.clone(),
        })
        .collect()
}

/// The text of a failed-attempt marker comment (`n/max: reason`), the reason cut so the
/// whole comment fits [`COMMENT_MAX`].
fn attempt_text(n: u32, max: u32, reason: &str) -> String {
    let head = format!("{ATTEMPT_MARKER} {n}/{max}: ");
    let units = |s: &str| s.encode_utf16().count();
    let room = COMMENT_MAX - units(&head);
    if units(reason) <= room {
        return format!("{head}{reason}");
    }
    let mut left = room - units(CUT_MARK);
    let kept: String = reason
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= left;
            left = left.saturating_sub(c.len_utf16());
            fits
        })
        .collect();
    format!("{head}{kept}{CUT_MARK}")
}

/// How a success line names an issue: its identifier, which finds it, and its title, which
/// a person reads.
fn issue_words(issue: &Issue) -> String {
    format!("issue {} \"{}\"", issue.identifier, issue.title)
}

/// The first line of `text`, cut to [`QUOTE_MAX`] characters, in quotes: `…` when anything
/// was left out.
fn quoted(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut quote: String = line.chars().take(QUOTE_MAX).collect();
    // A prefix of `text`, so shorter exactly when something was left out.
    if quote.len() < text.len() {
        quote.push('…');
    }
    format!("\"{quote}\"")
}

/// A span for a log line: `20s`, `4m10s`, `1h`, `1h5m`.
fn span(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, 0, _) => format!("{h}h"),
        (h, m, _) => format!("{h}h{m}m"),
    }
}

/// The line for `what`, a comment of the kind's own, which Linear did not take on `issue`,
/// failing with `e`. A `Decode` says it may have landed — Linear answered, and the reply
/// could not be read — rather than that it is lost.
fn lost_line(issue: &Issue, what: &str, e: &LinearError) -> String {
    let issue = issue_words(issue);
    match e {
        LinearError::Decode { .. } => format!(
            "linear answered {issue} with a reply the plugin could not read; {what} may or may \
             not have landed — {e}"
        ),
        _ => format!("{issue}: {what} is lost — {e}"),
    }
}

/// The warning for `automation`, a rule of the team keyed `team_key` that moves issues into
/// a state the service drives.
fn automation_line(team_key: &str, automation: &Automation) -> String {
    let branch = automation
        .branch
        .as_ref()
        .map(|pattern| format!(" for pull requests into \"{pattern}\""))
        .unwrap_or_default();
    format!(
        "team {team_key}: the \"{}\" pull request automation moves issues to \"{}\"{branch}, \
         which races afkd; set it to no action in Linear under Team settings > Issues > Rules \
         > Pull request and commit automations",
        automation.event.name(),
        automation.state
    )
}

/// The line for a team whose pull request automations could not be read, failing with `e`.
fn unread_automations_line(team_key: &str, e: &LinearError) -> String {
    format!("cannot check the pull request automations of team {team_key} — {e}")
}

/// The success line for a won claim.
fn claimed_line(issue: &Issue) -> String {
    format!("{ACTION_TAG} claimed {}", issue_words(issue))
}

/// The success line for a released lease.
fn released_line(issue: &Issue) -> String {
    format!("{ACTION_TAG} released claim on {}", issue_words(issue))
}

/// The handover line for a parked issue whose owner marker names a service this config no
/// longer runs. A handover is not a fault, so it is narrated, not diagnosed.
fn orphan_line(issue: &Issue, gone: &str) -> String {
    format!(
        "{ACTION_TAG} resuming {}, parked by service \"{gone}\" which this config no longer runs",
        issue_words(issue)
    )
}

/// The success line for a parked issue, naming the badge a person will see in Linear.
fn parked_line(issue: &Issue) -> String {
    format!(
        "{ACTION_TAG} parked {} awaiting a reply (label \"{NEEDS_INFO_LABEL}\")",
        issue_words(issue)
    )
}

/// The task text: the title, or the title, a blank line, then the description.
fn task_text(issue: &Issue) -> String {
    if issue.description.trim().is_empty() {
        issue.title.clone()
    } else {
        format!("{}\n\n{}", issue.title, issue.description)
    }
}

/// Where the issue sits among others: the line naming its parent, and a `## Sub-issues`
/// section listing each child with its state; `""` for an issue with neither.
fn render_family(issue: &Issue) -> String {
    let mut parts = Vec::new();
    if let Some(parent) = &issue.parent {
        parts.push(format!(
            "Sub-issue of {}: {}",
            parent.identifier, parent.title
        ));
    }
    if !issue.children.is_empty() {
        let mut s = String::from("## Sub-issues\n");
        for child in &issue.children {
            s.push('\n');
            s.push_str(&sub_issue_line(child));
        }
        parts.push(s);
    }
    parts.join("\n\n")
}

/// One sub-issue as the brief lists it: its identifier, its state and its title.
fn sub_issue_line(child: &Child) -> String {
    format!("- {} ({}) {}", child.identifier, child.state, child.title)
}

/// Text of the run-end watermark comment: the marker, `owner`, and the delivery boundary
/// `upto=<epoch-milliseconds>` the next run measures its delta from.
fn ran_text(owner: &str, upto: SystemTime) -> String {
    let millis = upto.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("{RAN_MARKER} owner={owner} upto={millis}")
}

/// The backstop comment posted at the end of a silent `discuss_with` turn. It carries no
/// marker: afkd posts it, so it is self-authored, which is what both the tail boundary and
/// the brief key on.
fn backstop_text(outcome: UnitOutcome, facts: &Facts) -> String {
    match outcome {
        UnitOutcome::Clean => "reviewed, nothing to add".to_string(),
        UnitOutcome::Park => "awaiting a human reply".to_string(),
        UnitOutcome::Failed => format!("run did not complete: {}", facts.fault().unwrap_or("")),
    }
}

/// Whether a comment's text, unescaped and its leading space dropped, starts with `marker`.
fn starts_with_marker(text: &str, marker: &str) -> bool {
    unescape(text).trim_start().starts_with(marker)
}

/// Whether a comment is the run-end watermark marker.
fn is_ran(text: &str) -> bool {
    starts_with_marker(text, RAN_MARKER)
}

/// Text of the park owner comment: the marker, the **configured service** that parked the
/// issue — never the claim owner, which changes on every restart — and the id of the
/// `claim_from` state it claimed the issue from.
fn park_text(service: &str, from_state_id: &str) -> String {
    format!("{PARK_MARKER} service={service} from={from_state_id}")
}

/// Whether a comment is the park owner marker — the prefix test, so a marker whose
/// `service=` is missing or garbled is still pruned, deleted and hidden from the brief.
fn is_park(text: &str) -> bool {
    starts_with_marker(text, PARK_MARKER)
}

/// The value after `key=` among the words of a marker comment starting with `marker`.
fn marker_field(text: &str, marker: &str, key: &str) -> Option<String> {
    let text = unescape(text);
    let t = text.trim_start();
    if !t.starts_with(marker) {
        return None;
    }
    let prefix = format!("{key}=");
    t.split_whitespace()
        .find_map(|w| w.strip_prefix(prefix.as_str()))
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The service named on the issue's **newest** `[afkd-park]` marker, if any — newest, since
/// the prune that should leave exactly one is best-effort. A newest marker whose value is
/// garbled names *nobody* rather than deferring to an older one.
fn park_owner(comments: &[Comment]) -> Option<String> {
    newest_park_field(comments, "service")
}

/// The id of the `claim_from` state named on the issue's **newest** `[afkd-park]` marker, if
/// any, read as [`park_owner`] reads the service. A marker with no `from=` names no state.
fn park_from(comments: &[Comment]) -> Option<String> {
    newest_park_field(comments, "from")
}

/// The value of `key=` on the issue's newest `[afkd-park]` marker.
fn newest_park_field(comments: &[Comment], key: &str) -> Option<String> {
    comments
        .iter()
        .filter(|c| is_park(&c.text))
        .max_by_key(|c| (c.posted_at, c.id.as_str()))
        .and_then(|c| marker_field(&c.text, PARK_MARKER, key))
}

/// The authors of the issue's `[afkd-park]` markers: afkd's own ids, since only the plugin
/// posts one.
fn park_authors(comments: &[Comment]) -> impl Iterator<Item = &str> {
    comments
        .iter()
        .filter(|c| is_park(&c.text))
        .map(|c| c.author.as_str())
}

/// The delivery boundary stamped on an `[afkd-ran]` marker's text, if present and parseable.
fn ran_upto(text: &str) -> Option<SystemTime> {
    marker_field(text, RAN_MARKER, "upto")
        .and_then(|s| s.parse::<u64>().ok())
        .map(|millis| UNIX_EPOCH + Duration::from_millis(millis))
}

/// The high-water mark set by prior `[afkd-ran]` markers: the newest delivery boundary they
/// carry. A marker whose `upto=` cannot be parsed contributes nothing.
fn watermark_of(comments: &[Comment]) -> Option<SystemTime> {
    comments.iter().filter_map(|c| ran_upto(&c.text)).max()
}

/// The one line between prior and new comments, for the parked sweep, the brief and the
/// delivery boundary alike: the later of the [`watermark_of`] and afkd's newest
/// **conversational** comment — control markers excluded, so this run's own claim cannot
/// mask every real human comment. On a park, that comment is the question the parking run
/// asked. `None` only when the issue carries neither.
fn feedback_boundary(comments: &[Comment], me: &SelfIds) -> Option<SystemTime> {
    let last_word = comments
        .iter()
        .filter(|c| is_afkd(c, me) && !is_control_marker(&c.text))
        .map(|c| c.posted_at)
        .max();
    watermark_of(comments).max(last_word)
}

/// The delivery boundary to stamp on this run's watermark: the [`feedback_boundary`] the
/// delta was measured from or the newest delivered comment, whichever is later — anchored to
/// Linear's post times, never the local clock.
fn delivered_upto(comments: &[Comment], me: &SelfIds, feedback: &[Comment]) -> SystemTime {
    let prior = feedback_boundary(comments, me);
    let newest_delivered = feedback.iter().map(|c| c.posted_at).max();
    [prior, newest_delivered]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(UNIX_EPOCH)
}

/// Whether a comment is one of afkd's **control markers**: any that opens on [`AFKD_MARK`],
/// the plugin's bookkeeping (claim / attempt / ran / park) and the notes a config keeps
/// under a mark of its own alike. None is speech, so each is dropped from the brief
/// entirely.
pub(crate) fn is_control_marker(text: &str) -> bool {
    starts_with_marker(text, AFKD_MARK)
}

/// Whether a comment is afkd's own: authored under one of its ids, or a control marker,
/// which nothing else writes.
pub(crate) fn is_afkd(c: &Comment, me: &SelfIds) -> bool {
    me.contains(&c.author) || is_control_marker(&c.text)
}

/// The human-feedback delta to deliver this run: comments posted strictly after the
/// [`feedback_boundary`], with afkd's own dropped, oldest-first. With no boundary, all human
/// comments are kept.
fn feedback_comments(comments: &[Comment], me: &SelfIds) -> Vec<Comment> {
    let boundary = feedback_boundary(comments, me);
    let mut kept: Vec<Comment> = comments
        .iter()
        .filter(|c| !is_afkd(c, me))
        .filter(|c| boundary.is_none_or(|b| c.posted_at > b))
        .cloned()
        .collect();
    kept.sort_by(|a, b| (a.posted_at, &a.id).cmp(&(b.posted_at, &b.id)));
    kept
}

/// One comment rendered for the brief: `**<speaker>:** <body>`, the speaker the literal
/// `afkd` for afkd's own, else the commenter's display name.
fn render_comment(c: &Comment, me: &SelfIds) -> String {
    let speaker = if is_afkd(c, me) {
        "afkd"
    } else {
        &c.author_name
    };
    format!("**{speaker}:** {}", c.text.trim())
}

/// Comments rendered as the brief renders a section of its thread: each [`render_comment`],
/// a blank line between two, every one ending its line. `""` for none.
fn render_comments(comments: &[&Comment], me: &SelfIds) -> String {
    comments
        .iter()
        .map(|c| format!("{}\n", render_comment(c, me)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The brief afkd writes to `task/README.md`: the task text, the issue's parent and sub-issues,
/// then the **full comment thread** — prior conversation and the new, actionable comments,
/// each under its own heading, both oldest-first. Control markers are dropped.
fn brief_text(issue: &Issue, comments: &[Comment], me: &SelfIds) -> String {
    let mut s = task_text(issue);
    let family = render_family(issue);
    if !family.is_empty() {
        s.push_str("\n\n");
        s.push_str(&family);
    }
    let new = feedback_comments(comments, me);
    let new_ids: HashSet<&str> = new.iter().map(|c| c.id.as_str()).collect();
    let mut prior: Vec<&Comment> = comments
        .iter()
        .filter(|c| !is_control_marker(&c.text))
        .filter(|c| !new_ids.contains(c.id.as_str()))
        .collect();
    prior.sort_by(|a, b| (a.posted_at, &a.id).cmp(&(b.posted_at, &b.id)));

    if !prior.is_empty() {
        s.push_str("\n\n## Earlier conversation\n\n");
        s.push_str(&render_comments(&prior, me));
    }
    if !new.is_empty() {
        s.push_str("\n\n## New comments\n\n");
        s.push_str(&render_comments(&new.iter().collect::<Vec<_>>(), me));
    }
    s
}

/// How old a comment is right now, saturating at zero for a time in the future. The one
/// place this kind reads a wall clock.
fn age_of(at: SystemTime) -> Duration {
    SystemTime::now().duration_since(at).unwrap_or_default()
}

/// Whether `comments` carry a still-live `[afkd-claim]` — someone's lease on this issue, so
/// the scan must step over it. Measured on the **renewal**, against the wall clock, with the
/// inclusive `<= lifetime` boundary [`won_claim`] uses.
fn has_live_claim(comments: &[Comment], lifetime: Duration) -> bool {
    comments
        .iter()
        .any(|c| is_claim(&c.text) && age_of(c.renewed_at) <= lifetime)
}

/// Whether an issue's `comments` pass the `discuss_with` claim gate. The boundary is afkd's
/// own last comment, a `[afkd-claim]` (the lease, not speech) and a `[afkd-park]`
/// (bookkeeping posted after the turn's last word) aside. On first sight — afkd never
/// commented — the issue fires unconditionally; after that, iff a comment past the boundary
/// is from an allowed author who is not afkd. The whole tail is scanned, so a disallowed
/// author cannot mask an allowed one.
fn discuss_tail_passes(comments: &[Comment], me: &SelfIds, gate: &DiscussGate) -> bool {
    let spoke = |c: &&Comment| me.contains(&c.author) && !is_claim(&c.text) && !is_park(&c.text);
    let Some(boundary) = comments.iter().filter(spoke).map(|c| c.posted_at).max() else {
        return true;
    };
    comments.iter().any(|c| {
        c.posted_at > boundary
            && !me.contains(&c.author)
            && (gate.anyone || gate.allowed.contains(&c.author))
    })
}

#[cfg(test)]
mod tests {
    //! No network: these drive the in-memory `MockTracker` on a fake clock.

    use super::*;
    use crate::common::{CaptureDiag, FakeClock, TempDir};
    use crate::settings::intake_config;
    use crate::tracker::{
        Action, AutomationEvent, Blocker, Child, MockTracker, Priority, Related, StateType,
        FILED_AT, MOCK_UPLOADS, SELF_ID, TEAM_ID,
    };
    use crate::wire::FileSource;
    use serde_json::json;
    use std::sync::Arc;

    /// An issue title carrying the delimiter a success line wraps it in, wide CJK, an emoji
    /// and an em dash.
    const TITLE: &str = "修复 the retry storm 🚨 — \"backoff\" resets";
    const BODY: &str = "The client retries forever.\n\n```rust\nlet backoff = Duration::ZERO;\n```";
    const DEVELOP: &str = "afkd::develop";
    const DISCUSS: &str = "afkd::discuss";

    /// The wall clock's second now: a claim's liveness is judged against it, so a comment
    /// meant to be live is stamped near it.
    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    struct Fx {
        tracker: Arc<MockTracker>,
        units: LinearUnits,
        clock: FakeClock,
        diag: CaptureDiag,
    }

    impl Fx {
        fn poll(&self) -> Option<Unit> {
            self.units
                .try_claim_next(&self.diag, &self.clock)
                .expect("the poll reaches the tracker")
        }

        /// The error a poll fails with.
        fn poll_err(&self) -> LinearError {
            match self.units.try_claim_next(&self.diag, &self.clock) {
                Ok(_) => panic!("the poll did not fail"),
                Err(e) => e,
            }
        }

        fn wire(&self) -> WireUnit {
            let unit = self.poll().expect("a unit");
            self.units.wire_unit(&unit, &[])
        }

        fn finish(&self, unit: &Unit, outcome: UnitOutcome) -> bool {
            self.units
                .finish(unit, outcome, &Facts::none(), &self.clock, &self.diag)
        }

        fn texts(&self, id: &str) -> Vec<String> {
            self.tracker
                .comments_on(id)
                .into_iter()
                .map(|c| c.text)
                .collect()
        }

        /// A second service armed on this very tracker, as `service` beside a daemon running
        /// `roster`, over `settings`: what the config the issues were parked under becomes
        /// once it is edited and the daemon restarted.
        fn rearm(&self, service: &str, roster: &[&str], settings: Value) -> Fx {
            Fx {
                tracker: Arc::clone(&self.tracker),
                units: arm(&self.tracker, service, roster, settings),
                clock: FakeClock::new(),
                diag: CaptureDiag::default(),
            }
        }
    }

    /// A service armed over `tracker` as `service`, beside a daemon running `roster`, over
    /// `settings` on top of the required ones.
    fn arm(
        tracker: &Arc<MockTracker>,
        service: &str,
        roster: &[&str],
        settings: Value,
    ) -> LinearUnits {
        let mut block = json!({"team": ["ENG"], "api_key": "lin_api_k", "claim_from": ["Todo"]});
        for (k, v) in settings.as_object().unwrap() {
            block[k] = v.clone();
        }
        let cfg = intake_config(&block).expect("valid settings");
        LinearUnits::new(
            Box::new(Arc::clone(tracker)),
            &cfg,
            Identity {
                owner: "afkd-4242".into(),
                service: service.into(),
                roster: roster.iter().map(|name| name.to_string()).collect(),
            },
        )
    }

    /// A team with a state of each category, every comment the plugin posts stamped ten
    /// minutes ago and on, and a service armed as `service` over `settings` on top of the
    /// required ones.
    fn fx_as(service: &str, settings: Value) -> Fx {
        let tracker = Arc::new(MockTracker::new());
        for (state, kind) in [
            ("Todo", "unstarted"),
            ("Backlog", "backlog"),
            ("In Progress", "started"),
            ("In Review", "started"),
            ("Done", "completed"),
            ("Canceled", "canceled"),
            ("Duplicate", "duplicate"),
        ] {
            tracker.add_state(state, kind);
        }
        tracker.set_clock(now_secs() - 600);
        let units = arm(&tracker, service, &[DEVELOP, DISCUSS], settings);
        Fx {
            tracker,
            units,
            clock: FakeClock::new(),
            diag: CaptureDiag::default(),
        }
    }

    /// The mock team's state named `name`.
    fn state(f: &Fx, name: &str) -> State {
        f.tracker
            .states(TEAM_ID)
            .unwrap()
            .into_iter()
            .find(|s| s.name == name)
            .expect("a seeded state")
    }

    fn fx(settings: Value) -> Fx {
        fx_as(DEVELOP, settings)
    }

    fn comment(id: &str, author: &str, text: &str, millis: u64) -> Comment {
        let at = UNIX_EPOCH + Duration::from_millis(millis);
        Comment {
            id: id.into(),
            text: text.into(),
            author: author.into(),
            author_name: format!("{author} (name)"),
            posted_at: at,
            renewed_at: at,
        }
    }

    fn me() -> SelfIds {
        SelfIds::viewer(SELF_ID.into())
    }

    /// The brief a wire unit hands over: the text of its first file.
    fn brief(wire: &WireUnit) -> &str {
        match &wire.files[0].source {
            FileSource::Text(text) => text,
            FileSource::From(from) => panic!("the brief is copied from {from}"),
        }
    }

    /// The mock's one team.
    fn eng() -> Team {
        Team {
            id: TEAM_ID.into(),
            key: "ENG".into(),
        }
    }

    /// Seed a live claim by a rival on `id`: what the scan steps over after reading the
    /// issue's comments.
    fn held(f: &Fx, id: &str) {
        f.tracker.seed_comment_by(
            id,
            &format!("rival-{id}"),
            "[afkd-claim] owner=afkd-17",
            "u-rival",
            now_secs() - 60,
        );
    }

    // --- pure helpers ---

    #[test]
    fn task_text_is_the_title_or_the_title_a_blank_line_and_the_description() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        f.tracker.add_issue("Todo", "ENG-2", TITLE, BODY);
        assert_eq!(task_text(&f.tracker.issue("ENG-1")), TITLE);
        assert_eq!(
            task_text(&f.tracker.issue("ENG-2")),
            format!("{TITLE}\n\n{BODY}")
        );
    }

    #[test]
    fn sanitize_keeps_an_identifier_and_folds_anything_else() {
        assert_eq!(sanitize("ENG-123"), "ENG-123");
        assert_eq!(sanitize("ÅÄÖ-1"), "----1");
        assert_eq!(sanitize(""), "issue");
    }

    #[test]
    fn instance_base_strips_only_an_instance_suffix() {
        assert_eq!(instance_base("afkd::develop+1"), Some("afkd::develop"));
        assert_eq!(instance_base("a+b+12"), Some("a+b"));
        for name in ["afkd::develop", "+1", "x+", "x+1a"] {
            assert_eq!(instance_base(name), None, "{name}");
        }
    }

    #[test]
    fn an_issue_key_round_trips_through_split() {
        let issue = "0f6c1d2e-3b4a-4c5d-8e9f-a0b1c2d3e4f5";
        let claim = "5e2a9c71-0d4b-4f3e-9a8c-7b6d5e4f3a21";
        let state = "1a2b3c4d-5e6f-4708-9a1b-2c3d4e5f6a7b";
        assert_eq!(
            split_issue_key(&issue_key(issue, claim, None)),
            Some((issue, claim, None))
        );
        assert_eq!(
            split_issue_key(&issue_key(issue, claim, Some(state))),
            Some((issue, claim, Some(state)))
        );
        assert_eq!(
            split_issue_key(&format!("{issue}#{claim}#")),
            Some((issue, claim, None))
        );
        assert_eq!(split_issue_key("no-hash"), None);
    }

    /// The watermark carries its boundary to the millisecond, so a comment posted half a
    /// second after the last one delivered is past it, and reads back exactly.
    #[test]
    fn the_upto_milliseconds_round_trip() {
        let at = UNIX_EPOCH + Duration::from_millis(1_793_095_080_087);
        let text = ran_text("afkd-4242", at);
        assert_eq!(text, "[afkd-ran] owner=afkd-4242 upto=1793095080087");
        assert_eq!(ran_upto(&text), Some(at));
        let comments = [
            comment("ran", SELF_ID, &text, 1_793_095_090_000),
            comment("same", "u-chen", "delivered", 1_793_095_080_087),
            comment("later", "u-chen", "half a second on", 1_793_095_080_587),
        ];
        let new: Vec<String> = feedback_comments(&comments, &me())
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(new, ["later"]);
        assert_eq!(ran_upto("[afkd-ran] owner=a upto=soon"), None);
    }

    /// A marker Linear hands back escaped reads as the marker it is: a watermark, a park
    /// marker naming its service, an attempt note, all hidden from the brief.
    #[test]
    fn an_escaped_marker_reads_as_its_marker() {
        let ran = r"\[afkd\-ran\] owner=afkd\-4242 upto=1793095080087";
        assert!(is_ran(ran));
        assert_eq!(
            ran_upto(ran),
            Some(UNIX_EPOCH + Duration::from_millis(1_793_095_080_087))
        );
        let park = r"\[afkd\-park\] service=afkd\:\:discuss";
        assert!(is_park(park));
        assert_eq!(
            park_owner(&[comment("p", SELF_ID, park, 1)]).as_deref(),
            Some("afkd::discuss")
        );
        for text in [
            ran,
            park,
            r"\[afkd-attempt\] 1/2: boom",
            r"\[afkd-claim\] owner=x",
        ] {
            assert!(is_control_marker(text), "{text}");
        }
        assert!(!is_control_marker(r"see \[afkd-ran\] above"));
    }

    #[test]
    fn an_attempt_note_is_cut_to_the_comment_bound() {
        assert_eq!(
            attempt_text(1, 2, "cargo test: 3 failed"),
            "[afkd-attempt] 1/2: cargo test: 3 failed"
        );
        let long = "看".repeat(20_000);
        let note = attempt_text(2, 2, &long);
        assert!(note.encode_utf16().count() <= COMMENT_MAX);
        assert!(note.ends_with(CUT_MARK));
        let wide = "🚨".repeat(9_000);
        let note = attempt_text(1, 1, &wide);
        assert!(
            note.encode_utf16().count() <= COMMENT_MAX,
            "a surrogate pair is never split"
        );
    }

    /// The first run sees every human comment; after a watermark, only those past it, and
    /// never afkd's own — under the viewer's id or the bot actor its claim came back as.
    #[test]
    fn feedback_is_what_humans_said_past_the_boundary() {
        let comments = [
            comment("h1", "u-otto", "Please cap it at 30s.", 1_000),
            comment("a1", SELF_ID, "Which header?", 2_000),
            comment("h2", "u-chen", "The Retry-After one.", 3_000),
            comment("b1", "bot-afkd", "Looking now.", 4_000),
        ];
        let ids = |me: &SelfIds| -> Vec<String> {
            feedback_comments(&comments, me)
                .into_iter()
                .map(|c| c.id)
                .collect()
        };
        assert_eq!(
            ids(&me()),
            ["h2", "b1"],
            "the bot's word reads as a human's to the viewer alone"
        );
        let both = me().with("bot-afkd");
        assert_eq!(
            ids(&both),
            Vec::<String>::new(),
            "its own last word bounds the delta"
        );
        let first_run = [comments[0].clone(), comments[2].clone()];
        let ids: Vec<String> = feedback_comments(&first_run, &me())
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["h1", "h2"]);
    }

    /// The brief: the title and description, the parent and each sub-issue with its state,
    /// then the earlier conversation and the new comments, each oldest-first, afkd's own
    /// words as `afkd` and every control marker dropped.
    #[test]
    fn the_brief_lists_the_parent_the_sub_issues_and_the_thread() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-7", TITLE, BODY);
        f.tracker.edit_issue("ENG-7", |i| {
            i.parent = Some(Related {
                identifier: "ENG-1".into(),
                title: "Epic: 重试 that works".into(),
            });
            i.children = vec![
                Child {
                    id: "ENG-8".into(),
                    identifier: "ENG-8".into(),
                    title: "Cap the backoff".into(),
                    state: "Todo".into(),
                },
                Child {
                    id: "ENG-9".into(),
                    identifier: "ENG-9".into(),
                    title: "Read Retry-After 🚦".into(),
                    state: "Done".into(),
                },
            ];
        });
        let comments = [
            comment("h1", "u-otto", "Please cap it.", 1_000),
            comment("a1", SELF_ID, "  Which cap?  ", 2_000),
            comment("m1", SELF_ID, "[afkd-ran] owner=a upto=2000", 2_500),
            comment("h2", "u-chen", "30s.\n\n```\nmax = 30\n```", 3_000),
        ];
        assert_eq!(
            brief_text(&f.tracker.issue("ENG-7"), &comments, &me()),
            format!(
                "{TITLE}\n\n{BODY}\n\nSub-issue of ENG-1: Epic: 重试 that works\n\n## Sub-issues\n\
                 \n- ENG-8 (Todo) Cap the backoff\n- ENG-9 (Done) Read Retry-After 🚦\
                 \n\n## Earlier conversation\n\n**u-otto (name):** Please cap it.\n\n**afkd:** \
                 Which cap?\n\n\n## New comments\n\n**u-chen (name):** 30s.\n\n```\nmax = 30\n```\n"
            )
        );
        f.tracker.add_issue("Todo", "ENG-2", "Bare", "");
        assert_eq!(brief_text(&f.tracker.issue("ENG-2"), &[], &me()), "Bare");
    }

    /// A note a config keeps on the issue under a mark of its own opening `[afkd-` is afkd's
    /// like a control marker: left out of the brief whoever posted it, and never delivered
    /// as a human's comment, escaped or as written.
    #[test]
    fn a_configs_own_note_is_left_out_of_the_brief() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-7", TITLE, BODY);
        let comments = [
            comment("h1", "u-otto", "Please cap it.", 1_000),
            comment(
                "n1",
                SELF_ID,
                "[afkd-step state]\n\n```json\n{}\n```",
                2_000,
            ),
            comment(
                "n2",
                "app-other-machine",
                r"\[afkd\-flow build\] red",
                3_000,
            ),
            comment("h2", "u-chen", "30s.", 4_000),
        ];
        assert_eq!(
            brief_text(&f.tracker.issue("ENG-7"), &comments, &me()),
            format!(
                "{TITLE}\n\n{BODY}\n\n## New comments\n\n**u-otto (name):** Please cap it.\n\n\
                 **u-chen (name):** 30s.\n"
            )
        );
        for text in ["[afkd-step plan]", r"  \[afkd\-step plan\]"] {
            assert!(is_control_marker(text), "{text}");
        }
        assert!(!is_control_marker("[afkd] a word on afkd"));
    }

    /// An issue is blocked while any `blocks` blocker is in a state not done; a completed,
    /// a canceled and a duplicate one hold nothing back.
    #[test]
    fn a_blocker_holds_an_issue_back_until_it_is_closed() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let with = |kinds: &[&str]| {
            let mut issue = f.tracker.issue("ENG-1");
            issue.blockers = kinds
                .iter()
                .map(|k| Blocker {
                    identifier: "ENG-0".into(),
                    state_kind: k.to_string(),
                })
                .collect();
            blocked(&issue)
        };
        assert!(!with(&[]));
        for open in ["triage", "backlog", "unstarted", "started"] {
            assert!(with(&[open]), "{open}");
            assert!(with(&["completed", open]), "{open} beside a done one");
        }
        assert!(!with(&["completed", "canceled", "duplicate"]));
    }

    // --- the pull request automations ---

    /// The warning for the `event` rule into `state`, with `branch` as the line words it.
    fn warning(event: &str, state: &str, branch: &str) -> String {
        format!(
            "team ENG: the \"{event}\" pull request automation moves issues to \
             \"{state}\"{branch}, which races afkd; set it to no action in Linear under Team \
             settings > Issues > Rules > Pull request and commit automations"
        )
    }

    /// How often the rules were read.
    fn rule_reads(f: &Fx) -> usize {
        f.tracker
            .calls()
            .iter()
            .filter(|c| **c == "read automations")
            .count()
    }

    /// A rule into a state the service drives is one line, however often it polls and moves:
    /// a `claim_from` one at the first check, another at the first move to its state, its
    /// branch named. A rule into a state it does not drive says nothing.
    #[test]
    fn a_rule_into_a_driven_state_is_logged_once() {
        let f = fx(json!({}));
        f.tracker
            .seed_automation("r1", AutomationEvent::Draft, "Todo", None);
        f.tracker
            .seed_automation("r2", AutomationEvent::PrOpen, "In Progress", None);
        f.tracker.seed_automation(
            "r3",
            AutomationEvent::Review,
            "In Review",
            Some("release/.*"),
        );
        f.tracker
            .seed_automation("r4", AutomationEvent::ReadyForMerge, "Done", None);
        for _ in 0..2 {
            f.poll();
            f.units.check_claim_from(&f.diag);
        }
        let mut expected = vec![warning("draft", "Todo", "")];
        assert_eq!(f.diag.errs(), expected);
        assert_eq!(rule_reads(&f), 1);

        for state in ["In Progress", "In Review", "In Progress", "Todo"] {
            f.units.check_moved_to("mock-org", "ENG", state, &f.diag);
        }
        expected.push(warning("PR open", "In Progress", ""));
        expected.push(warning(
            "review",
            "In Review",
            " for pull requests into \"release/.*\"",
        ));
        assert_eq!(f.diag.errs(), expected);
        assert_eq!(rule_reads(&f), 3, "once for each state new to it");
    }

    /// Until a poll has resolved the teams, the `claim_from` check asks nothing and says
    /// nothing, and is done at the next one that can.
    #[test]
    fn claim_from_is_checked_once_the_teams_are_resolved() {
        let f = fx(json!({}));
        f.tracker
            .seed_automation("r1", AutomationEvent::PrOpen, "Todo", None);
        f.units.check_claim_from(&f.diag);
        assert!(f.tracker.calls().is_empty(), "{:?}", f.tracker.calls());
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());
        f.poll();
        f.units.check_claim_from(&f.diag);
        assert_eq!(f.diag.errs(), [warning("PR open", "Todo", "")]);
    }

    /// A move in a team the service does not claim from, or in another workspace, is not
    /// checked.
    #[test]
    fn a_move_elsewhere_is_not_checked() {
        let f = fx(json!({}));
        f.tracker
            .seed_automation("r1", AutomationEvent::PrOpen, "In Progress", None);
        f.units
            .check_moved_to("mock-org", "OPS", "In Progress", &f.diag);
        f.units
            .check_moved_to("other-org", "ENG", "In Progress", &f.diag);
        assert_eq!(rule_reads(&f), 0);
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());
    }

    /// A read of the rules that fails is one line naming the team, at a poll and at a move.
    #[test]
    fn a_failed_read_of_the_rules_is_logged() {
        let f = fx(json!({}));
        f.tracker.fail(
            "read automations",
            LinearError::Status {
                stage: "read automations",
                status: 500,
                retry_after: None,
            },
        );
        f.poll();
        f.units.check_claim_from(&f.diag);
        f.units
            .check_moved_to("mock-org", "ENG", "In Progress", &f.diag);
        let line = "cannot check the pull request automations of team ENG — linear read \
                    automations: Linear returned status 500";
        assert_eq!(f.diag.errs(), [line, line]);
    }

    // --- the scan and the claim ---

    /// The won race hands over the issue as a unit: the identifier as its id and its key's
    /// uuid and claim, the uuid as its thread, every handle field as the full read after the
    /// win saw the issue, in the workspace the poll read, the viewer as `self`, the five env
    /// names, the workspace every slot is passed, and the brief.
    #[test]
    fn a_won_claim_hands_over_the_issue_as_a_unit() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-7", TITLE, BODY);
        f.tracker.seed_label("ENG-7", "afkd/ready");
        f.tracker.seed_label("ENG-7", "Väntar på svar");
        f.tracker.edit_issue("ENG-7", |i| {
            i.blockers = vec![Blocker {
                identifier: "ENG-3".into(),
                state_kind: "completed".into(),
            }];
            i.children = vec![Child {
                id: "ENG-8".into(),
                identifier: "ENG-8".into(),
                title: "c".into(),
                state: "Todo".into(),
            }];
            let detail = &mut i.detail;
            detail.priority = Priority::High;
            detail.estimate = Some(3);
            detail.due = Some("2026-12-24".into());
            detail.assignee_name = Some("陳大文".into());
            detail.creator = Some("otto".into());
            detail.project = Some("Trackers 🧭".into());
            detail.cycle = Some(12);
            detail.blocks = vec!["ENG-9".into()];
            detail.related = vec!["ENG-2".into()];
            detail.links = vec!["https://github.com/acme/widgets/pull/42".into()];
            detail.subscribers = vec!["otto".into(), "陳大文".into()];
        });
        f.tracker
            .seed_comment_by("ENG-7", "h1", "看起来不对 🚨", "u-chen", now_secs() - 3600);
        let wire = f.wire();
        let claim = &f.tracker.comments_on("ENG-7")[1];
        assert_eq!(claim.text, "[afkd-claim] owner=afkd-4242");
        assert_eq!(wire.id, "ENG-7");
        assert_eq!(wire.key, format!("ENG-7#{}", claim.id));
        assert_eq!(wire.thread, "ENG-7");
        assert_eq!(wire.me, SELF_ID);
        assert_eq!(wire.seen, ["h1".to_string(), claim.id.clone()]);
        assert_eq!(
            wire.fields,
            IssueFields {
                uuid: "ENG-7".into(),
                workspace: "acme".into(),
                team: "ENG".into(),
                title: TITLE.into(),
                url: "https://linear.app/acme/issue/ENG-7".into(),
                description: BODY.into(),
                branch: "eng-7".into(),
                state: "Todo".into(),
                state_type: StateType::Unstarted,
                priority: Priority::High,
                estimate: Some(3),
                due: Some("2026-12-24".into()),
                assignee: Some("陳大文".into()),
                delegate: None,
                creator: Some("otto".into()),
                project: Some("Trackers 🧭".into()),
                milestone: None,
                cycle: Some(12),
                labels: vec!["afkd/ready".into(), "Väntar på svar".into()],
                parent: None,
                sub_issues: vec!["ENG-8".into()],
                blocks: vec!["ENG-9".into()],
                blocked_by: vec!["ENG-3".into()],
                related: vec!["ENG-2".into()],
                similar: Vec::new(),
                duplicates: Vec::new(),
                duplicate_of: None,
                links: vec!["https://github.com/acme/widgets/pull/42".into()],
                subscribers: vec!["otto".into(), "陳大文".into()],
                created_at: FILED_AT,
                updated_at: FILED_AT,
                completed_at: None,
                canceled_at: None,
                archived: false,
                trashed: false,
            }
        );
        let calls = f.tracker.calls();
        let won = calls
            .iter()
            .rposition(|c| *c == "read comments")
            .expect("the claim's re-read");
        assert_eq!(calls[won + 1], "read issue", "the won issue is read whole");
        assert_eq!(
            wire.env,
            BTreeMap::from([
                (ENV_API_URL.into(), "https://api.linear.app/graphql".into()),
                (ENV_AUTHORIZATION.into(), "lin_api_mock".into()),
                (ENV_ISSUE_ID.into(), "ENG-7".into()),
                (ENV_ISSUE.into(), "ENG-7".into()),
            ])
        );
        assert_eq!(
            Value::Object(wire.args.clone()),
            json!({"workspace": {"api_key": "lin_api_k", "client_id": null,
                                 "client_secret": null, "base_url": "https://api.linear.app"}})
        );
        assert_eq!(wire.files.len(), 1);
        assert_eq!(wire.files[0].path, "task/README.md");
        assert_eq!(wire.files[0].path, TASK_FILE);
        assert!(brief(&wire).ends_with("## New comments\n\n**u-chen:** 看起来不对 🚨\n"));
        assert_eq!(
            f.diag.narrated(),
            [format!("[linear] claimed issue ENG-7 \"{TITLE}\"")]
        );
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());
    }

    /// A won claim's files: the one the description embeds and the one a comment links are
    /// written byte for byte into a fresh folder, one a control marker links is not fetched,
    /// and one Linear answers 404 for is said — with the issue, its url and why — and left
    /// out. The wire unit then hands over the brief with each fetched link written as its
    /// relative name and the 404's kept as its url, one `from` entry per file, and the handle's
    /// `description` as Linear has it.
    #[test]
    fn a_claimed_issues_linked_files_are_fetched_and_handed_over() {
        let f = fx(json!({}));
        let (png, pdf, gone, marked) = (
            format!("{MOCK_UPLOADS}acme/1/shot"),
            format!("{MOCK_UPLOADS}acme/2/report"),
            format!("{MOCK_UPLOADS}acme/3/gone"),
            format!("{MOCK_UPLOADS}acme/4/marked"),
        );
        let png_bytes = b"\x89PNG\r\n\x1a\n\0\xff\xfe--png--\r\n";
        let pdf_bytes = b"%PDF-1.7\r\n\0\xfe\xff--pdf--\r\n";
        f.tracker.seed_file(&png, png_bytes);
        f.tracker.seed_file(&pdf, pdf_bytes);
        f.tracker.seed_file(&marked, b"never read");
        let description = format!("{BODY}\n\n![shot.png]({png})");
        f.tracker.add_issue("Todo", "ENG-7", TITLE, &description);
        let at = |ago: u64| SystemTime::now() - Duration::from_secs(ago);
        f.tracker.push_comment(
            "ENG-7",
            "c1",
            &format!("See [report 修复.pdf](<{pdf}>) and [gone.log]({gone})."),
            "u-chen",
            at(60),
        );
        f.tracker.push_comment(
            "ENG-7",
            "m1",
            &format!("[afkd-step state] [log]({marked})"),
            SELF_ID,
            at(50),
        );
        let unit = f.poll().expect("a unit");
        let root = TempDir::new("fetch");
        let dir = root.path().join("task-files");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stale.txt"), "left by a crashed child").unwrap();

        let fetched = f.units.fetch_files(&unit, &dir, &f.diag);
        assert_eq!(
            fetched,
            [
                FetchedFile {
                    name: "shot.png".into(),
                    url: png.clone(),
                    path: dir.join("shot.png"),
                },
                FetchedFile {
                    name: "report 修复.pdf".into(),
                    url: pdf.clone(),
                    path: dir.join("report 修复.pdf"),
                },
            ]
        );
        assert_eq!(std::fs::read(dir.join("shot.png")).unwrap(), png_bytes);
        assert_eq!(
            std::fs::read(dir.join("report 修复.pdf")).unwrap(),
            pdf_bytes
        );
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            2,
            "a fresh folder holding the two files and nothing else"
        );
        let errs = f.diag.errs();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("issue ENG-7") && errs[0].contains(&gone) && errs[0].contains("404"),
            "{}",
            errs[0]
        );

        let wire = f.units.wire_unit(&unit, &fetched);
        assert_eq!(wire.files.len(), 3);
        assert_eq!(wire.files[0].path, "task/README.md");
        let text = brief(&wire);
        assert!(text.contains("![shot.png](<shot.png>)"), "{text}");
        assert!(
            text.contains("[report 修复.pdf](<report 修复.pdf>)"),
            "{text}"
        );
        assert!(text.contains(&format!("[gone.log]({gone})")), "{text}");
        assert!(!text.contains(&png) && !text.contains(&pdf), "{text}");
        assert_eq!(
            wire.files[1],
            WireFile::from_path("task/shot.png", dir.join("shot.png").to_str().unwrap())
        );
        assert_eq!(
            wire.files[2],
            WireFile::from_path(
                "task/report 修复.pdf",
                dir.join("report 修复.pdf").to_str().unwrap()
            )
        );
        assert_eq!(wire.fields.description, description, "Linear's own text");
    }

    /// Two files linked under one name are two files, the second numbered; an issue linking
    /// nothing leaves no folder and no line; and a folder that cannot be made is said once, the
    /// brief keeping every url.
    #[test]
    fn fetched_files_are_numbered_and_a_missing_folder_is_said() {
        let f = fx(json!({}));
        let (a, b) = (
            format!("{MOCK_UPLOADS}acme/1/a"),
            format!("{MOCK_UPLOADS}acme/2/b"),
        );
        f.tracker.seed_file(&a, b"first");
        f.tracker.seed_file(&b, b"second");
        f.tracker.add_issue(
            "Todo",
            "ENG-7",
            TITLE,
            &format!("[README.md]({a}) [README.md]({b})"),
        );
        f.tracker
            .add_issue("Todo", "ENG-8", "Nothing linked", "Just words.");
        let root = TempDir::new("fetch-numbered");
        let unit = f.poll().expect("a unit");
        assert_eq!(unit.identifier(), "ENG-7");
        let dir = root.path().join("task-files");
        let names: Vec<_> = f
            .units
            .fetch_files(&unit, &dir, &f.diag)
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(names, ["README-2.md", "README-3.md"]);
        assert_eq!(std::fs::read(dir.join("README-3.md")).unwrap(), b"second");

        let other = f.poll().expect("the next issue");
        assert_eq!(other.identifier(), "ENG-8");
        let none = root.path().join("none");
        assert!(f.units.fetch_files(&other, &none, &f.diag).is_empty());
        assert!(!none.exists());
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());

        let blocked = dir.join("README-2.md").join("below");
        let wire_files = f.units.fetch_files(&unit, &blocked, &f.diag);
        assert!(wire_files.is_empty());
        assert_eq!(f.diag.errs().len(), 1, "{:?}", f.diag.errs());
        let wire = f.units.wire_unit(&unit, &wire_files);
        assert_eq!(wire.files.len(), 1);
        assert!(brief(&wire).contains(&format!("[README.md]({a})")));
    }

    /// A full read of the won issue that fails is a tracker fault, not a claim: the claim
    /// comment is taken back, the poll fails with the read's error, and the issue is claimed
    /// on a later beat once Linear answers.
    #[test]
    fn a_won_issue_that_cannot_be_read_whole_gives_its_claim_back() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-7", TITLE, BODY);
        f.tracker.fail(
            "read issue",
            LinearError::Status {
                stage: "read issue",
                status: 503,
                retry_after: None,
            },
        );
        assert_eq!(
            f.poll_err().to_string(),
            "linear read issue: Linear returned status 503"
        );
        assert!(
            f.tracker.comments_on("ENG-7").is_empty(),
            "the claim was taken back"
        );
        assert!(f.diag.narrated().is_empty(), "nothing was claimed");
        f.tracker.clear_failure();
        assert_eq!(f.wire().id, "ENG-7");
    }

    /// The workspace is read on the first poll, kept for every claimed handle, and read no
    /// more; a poll that cannot read it is an idle beat's error, before any state is read.
    #[test]
    fn the_workspace_is_read_once_on_the_first_poll() {
        let f = fx(json!({}));
        assert_eq!(f.units.organization(), None);
        f.tracker.fail(
            "read organization",
            LinearError::Transport {
                stage: "read organization",
                reason: "mock failure".into(),
            },
        );
        assert_eq!(
            f.poll_err().to_string(),
            "linear read organization: no response (mock failure)"
        );
        assert!(!f.tracker.calls().contains(&"read issues"));
        f.tracker.clear_failure();
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        assert_eq!(f.wire().fields.workspace, "acme");
        f.tracker.add_issue("Todo", "ENG-2", TITLE, "");
        assert_eq!(f.wire().fields.workspace, "acme");
        let reads = f
            .tracker
            .calls()
            .iter()
            .filter(|c| **c == "read organization")
            .count();
        assert_eq!(reads, 2, "the failed read and the one kept");
        assert_eq!(
            f.units.organization().map(|o| o.url_key).as_deref(),
            Some("acme")
        );
    }

    /// Every state's scan asks Linear for what the gate keeps — the skipped labels and no
    /// open blocker here, each `only_*` filter beside them (`settings`' tests) — the same
    /// gate for every state.
    #[test]
    fn every_state_scan_asks_for_what_the_gate_keeps() {
        let f = fx(json!({"claim_from": [["Todo", "Backlog"]], "skip_labels": ["Blocked 🚧"]}));
        f.tracker.add_issue("Backlog", "ENG-1", TITLE, "");
        assert!(f.poll().is_some());
        let gate = json!({"and": [
            {"labels": {"every": {"name": {"nin": ["Blocked 🚧"]}}}},
            {"hasBlockedByRelations": {"eq": false}},
        ]});
        assert_eq!(
            f.tracker.gates(),
            [gate.clone(), gate],
            "Todo, then Backlog"
        );
    }

    /// `skip_labels` holds back an issue carrying any of its labels, in the state's read
    /// itself, and nothing is written to it.
    #[test]
    fn a_skipped_label_holds_an_issue_back() {
        let f = fx(json!({"skip_labels": [["Hold", "WIP 🚧"]]}));
        f.tracker.add_issue("Todo", "ENG-1", "held", "");
        f.tracker.seed_label("ENG-1", "WIP 🚧");
        f.tracker.add_issue("Todo", "ENG-2", "free", "");
        assert_eq!(f.wire().id, "ENG-2");
        assert!(
            f.tracker.comments_on("ENG-1").is_empty(),
            "ENG-1 was written to"
        );
        assert!(f.poll().is_none(), "ENG-2 is held, ENG-1 skipped");
    }

    /// A blocked issue is passed over in silence and the next claimed; once its blocker is
    /// done — completed, or canceled — it is claimed in its turn.
    #[test]
    fn a_blocked_issue_waits_until_its_blocker_is_done() {
        for done in ["completed", "canceled"] {
            let f = fx(json!({}));
            f.tracker.add_issue("Todo", "ENG-1", "blocked", "");
            f.tracker.edit_issue("ENG-1", |i| {
                i.blockers = vec![Blocker {
                    identifier: "ENG-0".into(),
                    state_kind: "started".into(),
                }]
            });
            f.tracker.add_issue("Todo", "ENG-2", "free", "");
            assert_eq!(f.wire().id, "ENG-2");
            assert!(f.tracker.comments_on("ENG-1").is_empty());
            assert!(f.poll().is_none(), "ENG-2 is held, ENG-1 still blocked");
            f.tracker
                .edit_issue("ENG-1", |i| i.blockers[0].state_kind = done.into());
            assert_eq!(f.wire().id, "ENG-1", "{done}");
        }
    }

    /// An issue someone holds a live claim on is stepped over without a write; a claim past
    /// its lifetime holds nothing.
    #[test]
    fn a_live_claim_is_stepped_over_and_a_stale_one_is_not() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "held", "");
        f.tracker.add_issue("Todo", "ENG-2", "stale", "");
        f.tracker.seed_comment_by(
            "ENG-1",
            "r1",
            r"\[afkd-claim\] owner=afkd\-17",
            "u-rival",
            now_secs() - 60,
        );
        f.tracker.seed_comment_by(
            "ENG-2",
            "r2",
            "[afkd-claim] owner=afkd-17",
            "u-rival",
            now_secs() - 2 * 3600,
        );
        assert_eq!(f.wire().id, "ENG-2");
        assert_eq!(
            f.texts("ENG-1"),
            [r"\[afkd-claim\] owner=afkd\-17"],
            "untouched"
        );
    }

    /// A rival's earlier live claim wins the race past the pre-scan: ours is deleted and the
    /// round lost.
    #[test]
    fn a_lost_race_takes_its_claim_back() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        f.tracker.seed_comment_by(
            "ENG-1",
            "r1",
            "[afkd-claim] owner=afkd-17",
            "u-rival",
            now_secs() - 900,
        );
        let round = f
            .units
            .attempt_claim(
                &eng(),
                f.tracker.issue("ENG-1"),
                &Origin {
                    claimed_from: state(&f, "Todo"),
                    source: None,
                },
                &me(),
                &f.diag,
                &f.clock,
            )
            .unwrap();
        assert!(matches!(round, ClaimRound::Lost));
        assert_eq!(f.texts("ENG-1"), ["[afkd-claim] owner=afkd-17"]);
        assert_eq!(
            f.clock.sleeps(),
            [Duration::from_secs(3)],
            "it settled three seconds before it re-read"
        );
    }

    /// The scan reads a state page by page, and with two `claim_from` states moves to the
    /// second past every issue the first holds back; the key names the second state.
    #[test]
    fn claim_from_pages_its_states_in_order() {
        let f = fx(json!({"claim_from": [["Todo", "Backlog"]]}));
        f.tracker.set_page(2);
        for n in 1..=5 {
            f.tracker.add_issue("Todo", &format!("ENG-{n}"), "held", "");
            held(&f, &format!("ENG-{n}"));
        }
        f.tracker
            .add_issue("Backlog", "ENG-9", "Bakgrund: stadsvy i skymning 🌆", "");
        let wire = f.wire();
        assert_eq!(wire.id, "ENG-9");
        assert!(wire.key.ends_with("#Backlog"), "{}", wire.key);
        let reads = f
            .tracker
            .calls()
            .iter()
            .filter(|c| **c == "read issues")
            .count();
        assert_eq!(reads, 4, "three pages of Todo, one of Backlog");
    }

    /// A `claim_from` naming a state the team lacks fails the poll naming it, before any
    /// state is read.
    #[test]
    fn a_state_the_team_lacks_fails_the_poll_naming_it() {
        let f = fx(json!({"claim_from": [["Todo", "Väntar ⏳"]]}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let e = f.poll_err();
        assert_eq!(
            e.to_string(),
            "linear resolve state: no workflow state named 'Väntar ⏳' in team ENG"
        );
        assert!(!f.tracker.calls().contains(&"read issues"));
    }

    /// The scan stops at its budget, says so once, and claims nothing.
    #[test]
    fn the_scan_stops_at_its_budget() {
        let mut f = fx(json!({}));
        f.clock = FakeClock::ticking(Duration::from_secs(4));
        for n in 1..=10 {
            f.tracker.add_issue("Todo", &format!("ENG-{n}"), "held", "");
            held(&f, &format!("ENG-{n}"));
        }
        f.tracker.add_issue("Todo", "ENG-11", "free", "");
        assert!(f.poll().is_none());
        assert_eq!(
            f.diag.errs(),
            [
                "linear poll: the scan ran past its 20s budget; the rest of it waits for the next \
              poll"
            ]
        );
        assert!(f.tracker.comments_on("ENG-11").is_empty());
    }

    // --- discuss_with ---

    /// `anyone`: an issue fires on first sight; once afkd has spoken it waits; a human's
    /// reply re-arms it; afkd's own reply — under its bot actor too — never does.
    #[test]
    fn discuss_with_anyone_waits_for_a_reply_after_afkd_speaks() {
        let f = fx_as(DISCUSS, json!({"discuss_with": "anyone"}));
        f.tracker
            .add_issue("Todo", "ENG-1", "Should we cap it?", "");
        let unit = f.poll().expect("first sight fires");
        f.tracker.push_comment(
            "ENG-1",
            "a1",
            "Yes — at 30s.",
            SELF_ID,
            SystemTime::now() - Duration::from_secs(5),
        );
        assert!(f.finish(&unit, UnitOutcome::Clean));
        assert!(f.poll().is_none(), "afkd spoke last");
        f.tracker.push_comment(
            "ENG-1",
            "b1",
            "And a bot note.",
            "bot-afkd",
            SystemTime::now() - Duration::from_secs(4),
        );
        assert!(
            f.poll().is_some(),
            "a word under an id the viewer is not reads as a human's"
        );

        let f = fx_as(DISCUSS, json!({"discuss_with": "anyone"}));
        f.tracker
            .add_issue("Todo", "ENG-1", "Should we cap it?", "");
        let unit = f.poll().unwrap();
        f.tracker.push_comment(
            "ENG-1",
            "a1",
            "Yes.",
            SELF_ID,
            SystemTime::now() - Duration::from_secs(5),
        );
        f.finish(&unit, UnitOutcome::Clean);
        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "Why 30s?",
            "u-chen",
            SystemTime::now() - Duration::from_secs(3),
        );
        assert!(f.poll().is_some(), "a reply re-arms it");
    }

    /// A named list is armed only by the users it names, and never by afkd, however it is
    /// named.
    #[test]
    fn discuss_with_a_user_is_armed_only_by_that_user() {
        let f = fx_as(
            DISCUSS,
            json!({"discuss_with": [["chen@acme.example", "me"]]}),
        );
        f.tracker.seed_user("chen@acme.example", "u-chen");
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let at = |ago: u64| SystemTime::now() - Duration::from_secs(ago);
        f.tracker
            .push_comment("ENG-1", "a1", "afkd asked", SELF_ID, at(60));
        f.tracker
            .push_comment("ENG-1", "h1", "Otto answered", "u-otto", at(50));
        assert!(f.poll().is_none(), "Otto is not on the list");
        f.tracker
            .push_comment("ENG-1", "a2", "afkd again", SELF_ID, at(40));
        assert!(f.poll().is_none(), "nor is afkd, named `me`");
        f.tracker
            .push_comment("ENG-1", "h2", "Chen answered", "u-chen", at(30));
        assert!(f.poll().is_some());
    }

    /// A silent discuss turn is backstopped, so afkd speaks last; one that spoke is not.
    #[test]
    fn a_silent_discuss_turn_is_backstopped() {
        let f = fx_as(DISCUSS, json!({"discuss_with": "anyone"}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        assert!(f.finish(&unit, UnitOutcome::Clean));
        assert_eq!(f.texts("ENG-1"), ["reviewed, nothing to add"]);
        assert!(
            f.texts("ENG-1").iter().all(|t| !is_ran(t)),
            "no watermark on this path"
        );
    }

    // --- finish, release, renew ---

    /// A clean finish posts one watermark carrying the claim read's boundary in
    /// milliseconds, prunes the prior one, and releases the claim last.
    #[test]
    fn a_clean_finish_leaves_one_watermark_and_releases() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        let asked = SystemTime::now() - Duration::from_secs(3600);
        f.tracker.push_comment(
            "ENG-1",
            "ran0",
            "[afkd-ran] owner=afkd-17 upto=1000",
            SELF_ID,
            asked,
        );
        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "Cap it.",
            "u-chen",
            asked + Duration::from_millis(87),
        );
        let unit = f.poll().unwrap();
        assert!(f.finish(&unit, UnitOutcome::Clean));
        let millis = (asked + Duration::from_millis(87))
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        assert_eq!(
            f.texts("ENG-1"),
            [
                "Cap it.".to_string(),
                format!("[afkd-ran] owner=afkd-4242 upto={millis}")
            ]
        );
        assert_eq!(
            f.diag.narrated().last().unwrap(),
            &format!("[linear] released claim on issue ENG-1 \"{TITLE}\"")
        );
    }

    /// A finish whose release does not land is held, and the release replays it; once the
    /// claim is gone the key is free. A finish owed past the retry window reverses the
    /// issue to the bottom of its state.
    #[test]
    fn an_undelivered_finish_is_held_and_release_delivers_it() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        let key = unit.key();
        let down = LinearError::Transport {
            stage: "delete comment",
            reason: "mock failure".into(),
        };
        f.tracker.fail("delete comment", down.clone());
        assert!(!f.finish(&unit, UnitOutcome::Clean));
        assert_eq!(
            f.units.release_stale(&key, f.clock.now(), &f.diag),
            Some(false),
            "still owed"
        );
        f.tracker.clear_failure();
        assert_eq!(
            f.units.release_stale(&key, f.clock.now(), &f.diag),
            Some(true)
        );
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
        assert!(
            !f.tracker
                .actions()
                .iter()
                .any(|a| matches!(a, Action::Move { .. })),
            "a delivered finish moves nothing"
        );

        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        f.tracker.add_issue("Todo", "ENG-2", "queued", "");
        let unit = f.poll().unwrap();
        f.tracker.fail("delete comment", down);
        f.finish(&unit, UnitOutcome::Clean);
        f.clock.advance(RETRY_FOR);
        assert_eq!(
            f.units.release_stale(&unit.key(), f.clock.now(), &f.diag),
            Some(true)
        );
        assert!(
            f.diag.errs().contains(
                &"giving up on the finish for issue ENG-1 \"t\" after 1h: \
             the claim release still owed — linear delete comment: no response (mock failure); \
             returning it to \"Todo\""
                    .to_string()
            ),
            "{:?}",
            f.diag.errs()
        );
        assert_eq!(
            f.tracker.in_state("Todo"),
            ["ENG-2", "ENG-1"],
            "to the bottom"
        );
    }

    /// A crash victim's claim is pruned and its issue put back at the bottom of the state it
    /// came from — the key's own, else the first `claim_from` state; a key with no `#` names
    /// nothing, and one whose state no team holds moves nothing and says so.
    #[test]
    fn release_reverses_a_crashed_claim_to_the_bottom_of_its_state() {
        let f = fx(json!({"claim_from": [["Todo", "Backlog"]]}));
        f.tracker.add_issue("In Progress", "ENG-1", "crashed", "");
        f.tracker.add_issue("Todo", "ENG-2", "waiting", "");
        f.tracker.add_issue("Backlog", "ENG-3", "waiting too", "");
        f.tracker.seed_comment(
            "ENG-1",
            "claim1",
            "[afkd-claim] owner=afkd-17",
            now_secs() - 60,
        );
        assert_eq!(
            f.units
                .release_stale("ENG-1#claim1", f.clock.now(), &f.diag),
            Some(true)
        );
        assert_eq!(f.tracker.in_state("Todo"), ["ENG-2", "ENG-1"]);
        assert!(f.tracker.comments_on("ENG-1").is_empty());
        f.tracker.seed_comment(
            "ENG-1",
            "claim2",
            "[afkd-claim] owner=afkd-17",
            now_secs() - 60,
        );
        assert_eq!(
            f.units
                .release_stale("ENG-1#claim2#Backlog", f.clock.now(), &f.diag),
            Some(true)
        );
        assert_eq!(f.tracker.in_state("Backlog"), ["ENG-3", "ENG-1"]);
        assert_eq!(
            f.units.release_stale("garbage", f.clock.now(), &f.diag),
            None
        );
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());
        assert_eq!(
            f.units
                .release_stale("ENG-1#claim3#Gone", f.clock.now(), &f.diag),
            Some(true)
        );
        assert_eq!(
            f.diag.errs(),
            [
                "linear delete comment: Entity not found: Comment",
                "linear resolve state: no workflow state Gone in the teams this service claims \
                 from",
            ]
        );
        assert_eq!(f.tracker.in_state("Backlog"), ["ENG-3", "ENG-1"]);
    }

    /// A unit afkd handed back before its run is unclaimed where it stands: its claim is
    /// pruned and the issue keeps its place at the head of its state. A failed delete is
    /// diagnosed and still moves nothing; a key with no `#` names nothing.
    #[test]
    fn a_hand_back_prunes_the_claim_and_leaves_the_issue_in_place() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, BODY);
        f.tracker.add_issue("Todo", "ENG-2", "queued", "");
        f.tracker.add_issue("Todo", "ENG-3", "queued too", "");
        let unit = f.poll().unwrap();
        assert_eq!(unit.identifier(), "ENG-1");
        f.units.hand_back(&unit, &f.diag);
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
        assert_eq!(f.tracker.in_state("Todo"), ["ENG-1", "ENG-2", "ENG-3"]);

        let unit = f.poll().unwrap();
        assert_eq!(unit.identifier(), "ENG-1", "the head is claimed again");
        f.tracker.fail(
            "delete comment",
            LinearError::Transport {
                stage: "delete comment",
                reason: "mock failure".into(),
            },
        );
        f.units.hand_back(&unit, &f.diag);
        assert_eq!(
            f.diag.errs(),
            ["linear delete comment: no response (mock failure)"]
        );
        assert_eq!(f.tracker.in_state("Todo"), ["ENG-1", "ENG-2", "ENG-3"]);
        assert!(
            !f.tracker
                .actions()
                .iter()
                .any(|a| matches!(a, Action::Move { .. })),
            "a hand-back moves nothing"
        );
    }

    #[test]
    fn renewing_edits_the_claim_in_place() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        f.units.renew(&unit, 3, &f.diag);
        assert_eq!(
            f.tracker.actions(),
            [Action::EditComment {
                comment: unit.claim_id.clone(),
                text: "[afkd-claim] owner=afkd-4242 renewal=3".into()
            }]
        );
    }

    /// A faulted attempt is noted on the issue; one Linear does not take is said and lost,
    /// and one with no sentence notes nothing.
    #[test]
    fn a_faulted_attempt_is_noted_or_said_lost() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        f.units
            .attempt_failed(&unit, 1, 2, Some("cargo test: 3 failed"), &f.diag);
        f.units.attempt_failed(&unit, 2, 2, None, &f.diag);
        assert_eq!(
            f.texts("ENG-1")[1..],
            ["[afkd-attempt] 1/2: cargo test: 3 failed"]
        );
        f.tracker.fail(
            "post comment",
            LinearError::Refused {
                stage: "post comment",
                status: 429,
                message: "Rate limit exceeded".into(),
                kind: "ratelimited".into(),
                retry_after: Some(Duration::from_secs(7)),
            },
        );
        f.units
            .attempt_failed(&unit, 2, 2, Some("again\n修复 🚨"), &f.diag);
        assert_eq!(f.texts("ENG-1").len(), 2, "nothing more landed");
        assert_eq!(
            f.diag.errs(),
            [
                "issue ENG-1 \"t\": the comment \"[afkd-attempt] 2/2: again…\" is lost — linear \
                 post comment: Linear refused it (429): Rate limit exceeded"
            ]
        );
        f.tracker.fail(
            "post comment",
            LinearError::Decode {
                stage: "post comment",
                reason: "eof".into(),
            },
        );
        f.units.attempt_failed(&unit, 2, 2, Some("x"), &f.diag);
        assert_eq!(
            f.diag.errs()[1],
            "linear answered issue ENG-1 \"t\" with a reply the plugin could not read; the \
             comment \"[afkd-attempt] 2/2: x\" may or may not have landed — linear post comment: \
             undecodable response (eof)"
        );
    }

    /// A watermark Linear does not take is said and lost, and its priors are kept: the
    /// newest that landed is still the one a run reads.
    #[test]
    fn a_watermark_linear_does_not_take_keeps_its_priors() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        f.tracker.push_comment(
            "ENG-1",
            "ran0",
            "[afkd-ran] owner=afkd-17 upto=1000",
            SELF_ID,
            SystemTime::now() - Duration::from_secs(3600),
        );
        let unit = f.poll().unwrap();
        f.tracker.fail(
            "post comment",
            LinearError::Status {
                stage: "post comment",
                status: 503,
                retry_after: None,
            },
        );
        assert!(
            f.finish(&unit, UnitOutcome::Clean),
            "the release still lands"
        );
        assert_eq!(
            f.texts("ENG-1"),
            ["[afkd-ran] owner=afkd-17 upto=1000"],
            "the prior watermark is kept, the claim released"
        );
        assert_eq!(
            f.diag.errs(),
            [format!(
                "issue ENG-1 \"{TITLE}\": the comment \"[afkd-ran] owner=afkd-4242 upto=1000\" is \
                 lost — linear post comment: Linear returned status 503"
            )]
        );
    }

    #[test]
    fn classify_parks_on_the_marker_and_otherwise_keeps_afkds_verdict() {
        let scratch = TempDir::new("classify");
        assert_eq!(
            LinearUnits::classify(scratch.path(), UnitOutcome::Clean),
            UnitOutcome::Clean
        );
        std::fs::write(scratch.path().join(PARK_FILE), b"").unwrap();
        assert_eq!(
            LinearUnits::classify(scratch.path(), UnitOutcome::Failed),
            UnitOutcome::Park
        );
    }

    // --- the park ---

    /// Run one issue to a park: claimed, the question asked, finished parked.
    fn park(f: &Fx, id: &str) -> Unit {
        let unit = f.poll().expect("a unit");
        assert_eq!(unit.identifier(), id);
        f.tracker.push_comment(
            id,
            "q1",
            "Should the total show the net or the tax? 🧾",
            SELF_ID,
            SystemTime::now() - Duration::from_secs(120),
        );
        assert!(f.finish(&unit, UnitOutcome::Park));
        unit
    }

    /// A park badges the issue, posts the owner marker, and releases the claim, in that
    /// order; a reply re-arms it ahead of `claim_from`, the badge and marker coming off.
    #[test]
    fn a_parked_issue_answered_is_reclaimed_and_unbadged() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        park(&f, "ENG-1");
        assert_eq!(f.tracker.issue("ENG-1").labels, [NEEDS_INFO_LABEL]);
        assert!(f
            .texts("ENG-1")
            .contains(&"[afkd-park] service=afkd::develop from=Todo".to_string()));
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
        assert!(f.diag.narrated().contains(&format!(
            "[linear] parked issue ENG-1 \"{TITLE}\" awaiting a reply (label \"Needs Info\")"
        )));
        f.tracker.add_issue("Todo", "ENG-2", "queued", "");
        assert_eq!(
            f.poll().unwrap().identifier(),
            "ENG-2",
            "unanswered, so the scan goes on"
        );

        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "The net — tax gets its own line.",
            "u-otto",
            SystemTime::now() - Duration::from_secs(30),
        );
        let unit = f.poll().expect("the answer re-arms it");
        assert_eq!(unit.identifier(), "ENG-1");
        assert!(f.tracker.issue("ENG-1").labels.is_empty(), "unbadged");
        assert!(
            f.texts("ENG-1").iter().all(|t| !is_park(t)),
            "the marker is gone"
        );
        assert!(brief(&f.units.wire_unit(&unit, &[]))
            .ends_with("## New comments\n\n**u-otto:** The net — tax gets its own line.\n"));
    }

    /// Another live service's parked issue is swept past in silence, and one naming a
    /// service the config no longer runs is taken over with one line — when its marker
    /// records a state this service claims from, else it is passed over in silence too. The
    /// takeover claims the issue from that state, though it sits In Progress.
    #[test]
    fn a_parked_issue_is_resumed_only_by_its_parker_or_as_an_orphan() {
        let parked = |marker: &str| {
            let f = fx(json!({}));
            f.tracker.add_issue("In Progress", "ENG-1", "t", "");
            f.tracker.seed_label("ENG-1", NEEDS_INFO_LABEL);
            let at = |ago: u64| SystemTime::now() - Duration::from_secs(ago);
            f.tracker
                .push_comment("ENG-1", "q", "Which one?", SELF_ID, at(120));
            f.tracker
                .push_comment("ENG-1", "p", marker, SELF_ID, at(110));
            f.tracker
                .push_comment("ENG-1", "h", "This one.", "u-otto", at(60));
            f
        };
        let untouched = |f: &Fx| {
            assert!(f
                .tracker
                .comments_on("ENG-1")
                .iter()
                .all(|c| !is_claim(&c.text)));
            assert!(f.diag.narrated().is_empty(), "{:?}", f.diag.narrated());
        };
        let f = parked("[afkd-park] service=afkd::discuss from=Todo");
        assert!(f.poll().is_none(), "the discusser's");
        untouched(&f);

        for marker in [
            "[afkd-park] service=afkd::gone+2",
            "[afkd-park] service=afkd::gone+2 from=In Review",
        ] {
            let f = parked(marker);
            assert!(
                f.poll().is_none(),
                "{marker}: no state this service claims from"
            );
            untouched(&f);
        }

        let f = parked("[afkd-park] service=afkd::gone+2 from=Todo");
        let unit = f.poll().expect("the orphan is taken over");
        assert_eq!(unit.identifier(), "ENG-1");
        assert_eq!(unit.claimed_from, state(&f, "Todo"));
        assert_eq!(unit.issue().state.name, "In Progress");
        assert_eq!(unit.source, None, "its key names the first state: Todo");
        assert!(f.diag.narrated().contains(
            &"[linear] resuming issue ENG-1 \"t\", parked by \
             service \"afkd::gone\" which this config no longer runs"
                .to_string()
        ));

        // Its own parker's marker, from an older version, names no state: it still resumes.
        let f = parked("[afkd-park] service=afkd::develop");
        let unit = f.poll().expect("the parker resumes it");
        assert_eq!(unit.claimed_from, state(&f, "Todo"));
        assert!(f
            .diag
            .narrated()
            .iter()
            .all(|l| !l.contains("no longer runs")));
    }

    /// An issue parked under a develop service that has since been renamed is taken, once
    /// its question is answered, by the renamed develop service, which claims from the state
    /// it was parked from — never by a review service, which claims from another.
    #[test]
    fn a_renamed_develop_service_takes_the_issue_and_a_review_service_leaves_it() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
        park(&f, "ENG-1");
        assert!(f
            .texts("ENG-1")
            .contains(&"[afkd-park] service=afkd::develop from=Todo".to_string()));
        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "Appen.",
            "u-otto",
            SystemTime::now() - Duration::from_secs(30),
        );
        let roster = ["flow::develop", "flow::review"];
        let review = f.rearm(
            "flow::review",
            &roster,
            json!({"claim_from": ["In Review"]}),
        );
        assert!(review.poll().is_none(), "a review does not build");
        assert!(review.diag.narrated().is_empty());
        assert!(
            f.texts("ENG-1").iter().all(|t| !is_claim(t)),
            "it left no claim"
        );
        assert!(f.tracker.issue("ENG-1").labels == [NEEDS_INFO_LABEL]);

        let develop = f.rearm("flow::develop", &roster, json!({}));
        let unit = develop
            .poll()
            .expect("the renamed develop service takes it");
        assert_eq!(unit.identifier(), "ENG-1");
        assert_eq!(unit.claimed_from, state(&f, "Todo"));
        assert!(develop.diag.narrated().contains(&format!(
            "[linear] resuming issue ENG-1 \"{TITLE}\", parked by service \"afkd::develop\" \
             which this config no longer runs"
        )));
        assert!(f.tracker.issue("ENG-1").labels.is_empty());
    }

    /// A parked issue sitting In Progress and resumed, then handed back unbuilt or released
    /// after a failed `on_claim`, lands in Todo, at the bottom, not In Progress.
    #[test]
    fn a_resume_that_runs_nothing_returns_the_issue_to_todo() {
        let resumed = || {
            let f = fx(json!({}));
            f.tracker.add_issue("Todo", "ENG-1", TITLE, "");
            park(&f, "ENG-1");
            let in_progress = state(&f, "In Progress");
            f.tracker.edit_issue("ENG-1", |i| i.state = in_progress);
            f.tracker.add_issue("Todo", "ENG-2", "queued", "");
            f.tracker.push_comment(
                "ENG-1",
                "h1",
                "Appen.",
                "u-otto",
                SystemTime::now() - Duration::from_secs(30),
            );
            let unit = f.poll().expect("the answer resumes it");
            assert_eq!(unit.identifier(), "ENG-1");
            assert_eq!(f.tracker.in_state("In Progress"), ["ENG-1"]);
            (f, unit)
        };

        let (f, unit) = resumed();
        f.units.hand_back(&unit, &f.diag);
        assert_eq!(f.tracker.in_state("Todo"), ["ENG-2", "ENG-1"]);
        assert!(f.tracker.in_state("In Progress").is_empty());
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());

        let (f, unit) = resumed();
        assert_eq!(
            f.units.release_stale(&unit.key(), f.clock.now(), &f.diag),
            Some(true)
        );
        assert_eq!(f.tracker.in_state("Todo"), ["ENG-2", "ENG-1"]);
        assert!(f.tracker.in_state("In Progress").is_empty());
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
        assert!(f.diag.errs().is_empty(), "{:?}", f.diag.errs());
    }

    /// A blocker added while an issue was parked holds it back as one at the first claim
    /// would, and a denied label is a live veto.
    #[test]
    fn a_parked_issue_is_held_by_a_new_blocker_or_a_denied_label() {
        let f = fx(json!({"skip_labels": "Hold"}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        park(&f, "ENG-1");
        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "Go ahead.",
            "u-otto",
            SystemTime::now() - Duration::from_secs(30),
        );
        f.tracker.edit_issue("ENG-1", |i| {
            i.blockers = vec![Blocker {
                identifier: "ENG-0".into(),
                state_kind: "started".into(),
            }]
        });
        assert!(f.poll().is_none(), "blocked");
        f.tracker.edit_issue("ENG-1", |i| i.blockers.clear());
        f.tracker.seed_label("ENG-1", "Hold");
        assert!(f.poll().is_none(), "held");
        f.tracker
            .edit_issue("ENG-1", |i| i.labels.retain(|l| l != "Hold"));
        assert!(f.poll().is_some());
    }

    /// An app whose comments come back under its bot actor reads its own question as its
    /// own: the parked issue waits for a human, and the claim's author joins the self set.
    #[test]
    fn an_app_whose_comments_carry_its_bot_actor_reads_its_own_words_as_its_own() {
        let f = fx(json!({}));
        f.tracker.post_as("bot-afkd");
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        assert_eq!(unit.me(), &me().with("bot-afkd"));
        f.tracker.push_comment(
            "ENG-1",
            "q1",
            "Which header?",
            "bot-afkd",
            SystemTime::now() - Duration::from_secs(120),
        );
        assert!(f.finish(&unit, UnitOutcome::Park));
        assert!(f.poll().is_none(), "its own question is no answer");
        f.tracker.push_comment(
            "ENG-1",
            "h1",
            "Retry-After.",
            "u-chen",
            SystemTime::now() - Duration::from_secs(60),
        );
        let unit = f.poll().unwrap();
        let wire = f.units.wire_unit(&unit, &[]);
        let brief = brief(&wire);
        assert!(
            brief.ends_with(
                "## Earlier conversation\n\n**afkd:** Which header?\n\n\n## New \
                             comments\n\n**u-chen:** Retry-After.\n"
            ),
            "{brief}"
        );
    }

    /// The badge that cannot land holds the claim; the release replays it and only then
    /// lets the claim go.
    #[test]
    fn a_park_whose_badge_cannot_land_is_held() {
        let f = fx(json!({}));
        f.tracker.add_issue("Todo", "ENG-1", "t", "");
        let unit = f.poll().unwrap();
        f.tracker.fail(
            "add label",
            LinearError::Status {
                stage: "add label",
                status: 503,
                retry_after: None,
            },
        );
        assert!(!f.finish(&unit, UnitOutcome::Park));
        assert!(
            f.texts("ENG-1").iter().any(|t| is_claim(t)),
            "the claim is held"
        );
        f.tracker.clear_failure();
        assert_eq!(
            f.units.release_stale(&unit.key(), f.clock.now(), &f.diag),
            Some(true)
        );
        assert_eq!(f.tracker.issue("ENG-1").labels, [NEEDS_INFO_LABEL]);
        assert!(f.texts("ENG-1").iter().all(|t| !is_claim(t)));
    }
}
