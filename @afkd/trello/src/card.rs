//! The `intake` kind's **vendor half**: the Trello-specific side of afkd's unit spine,
//! ported from afkd's built-in `TrelloCardUnits` and re-seated on the plugin wire.
//!
//! afkd keeps the spine — the cadence, the queue lane, the claim journal, the attempt
//! loop, the framing of `task/README.md`, the mid-run watch. What lives here is what only a board
//! can answer: the comment-lock claim, the eligibility gates, the parked-card sweep and
//! its ownership rule, the brief, the attempt markers, the park badge and owner marker
//! at the end of a run, and the owed-finish retry a `held` finish leaves for `release`.
//! It reaches the board through the mockable [`BoardClient`] seam, so that logic is
//! unit-tested with no network against the in-memory `MockBoard`.
//!
//! Work is only ever *claimed from the source list*, or re-claimed by the parked sweep
//! from wherever a badged card sits; a card already in the in-progress list is never
//! picked up.
//!
//! Every text that crosses the board — the claim, watermark, attempt and park comments,
//! the backstop, the brief — and every narrated line is the built-in's, byte for byte, so
//! a card the built-in claimed, marked or parked reads identically here, and the other
//! way round.
//!
//! The wire changes three things. afkd's stop is invisible here, so a claim never
//! abandons mid-settle: a unit polled during a stop is handed straight back with a
//! `release` marked `handed_back`, which leaves the card in its place
//! ([`hand_back`](TrelloUnits::hand_back)). The poll runs under a scan budget, so one slow
//! board does not hold a beat's scan for long. And the lines go to [`Diag`], whose running
//! form is stderr.
//!
//! A claimed card's key is `trello:<card id>`, the key a read of the same card hands out, so
//! the claimed card and the card read are `==`. What a release needs of the claim — its
//! comment, and the list the card was claimed from — is the plugin's own [`ClaimRecord`],
//! kept in memory and, when afkd names the plugin's directory, in a file there, so a restart
//! still returns a second-list card to its list. A `trello:` key with no record is released
//! by a rule that holds across a restart ([`release_unrecorded`](TrelloUnits::release_unrecorded)).
//!
//! A claim comment of ours that is given up and cannot be deleted would keep every service
//! off its card for the claim's lifetime. The plugin remembers it, in memory or in a file in
//! that same directory, and each poll tries the delete again
//! ([`delete_dropped`](TrelloUnits::delete_dropped)).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::attachment::{write_atomic, MAX_ATTACHMENT_BYTES};
use crate::board::{BoardClient, BoardError, Card, Checklist, Comment};
use crate::card_files::{self, BRIEF_NOTE, COMMENTS_FILE, DESCRIPTION_FILE};
use crate::claim::{
    claim_owner, claim_renewal_text, claim_text, is_claim, won_claim, ClaimMarker, CLAIM_LIFETIME,
    CLAIM_SETTLE,
};
use crate::client::ListPosition;
use crate::common::{
    lock, Clock, Diag, ScanBudget, ENV_API_KEY, ENV_BOARD_ID, ENV_CARD_ID, ENV_TOKEN,
};
use crate::file::{brief_with_files, files_linked_by, task_file_name};
use crate::handles::{parse_read_key, read_key, CardFields};
use crate::settings::{BoardConfig, DiscussWith, MemberRef};
use crate::wire::{with_brief_from, Facts, FileSource, UnitOutcome, WireFile, WireUnit};
use crate::{COMMENTS_TASK_FILE, DESCRIPTION_TASK_FILE, PARK_FILE, TASK_DIR, TASK_FILE};

/// The brief's own file in a claim's task-files folder, beside the downloads: a download is
/// never named so, as its name is a file's own, in a folder of its own.
const BRIEF_FILE: &str = "README.md";

/// Marker prefix on a failed-attempt comment.
const ATTEMPT_MARKER: &str = "[afkd-attempt]";

/// How long an owed finish is retried, from its first failure, before it is given up.
const RETRY_FOR: Duration = Duration::from_secs(60 * 60);

/// How much of a comment a log line quotes.
const QUOTE_MAX: usize = 80;

/// The bound on remembered undelivered finishes. Empty in the steady state — every
/// `release` drains its entry — so this only bites where afkd never asks.
const PENDING_MAX: usize = 64;

/// Trello's limit on a comment's length, in UTF-16 code units: what a JavaScript string's
/// `length` counts, and never fewer than its characters.
const COMMENT_MAX: usize = 16_384;

/// What an attempt note whose reason was cut to [`COMMENT_MAX`] ends with.
const CUT_MARK: &str = "… (cut; see run.log)";

/// Marker prefix on the durable high-water-mark comment posted at run end.
const RAN_MARKER: &str = "[afkd-ran]";

/// Marker prefix on the **park owner** comment: posted when a run parks a card, naming
/// the configured service that parked it, so [`scan_parked`](TrelloUnits::scan_parked)
/// hands the card back to that service alone. Present only while the card is parked —
/// the re-claim deletes it ([`attempt_claim`](TrelloUnits::attempt_claim)).
///
/// A comment of its own rather than a field on the [`RAN_MARKER`] watermark: the
/// `discuss_with` grooming path posts no watermark at all, and a discuss service parks
/// just as a dev service does.
const PARK_MARKER: &str = "[afkd-park]";

/// The label the kind adds when a run **parks** a card awaiting a human reply, and takes
/// off again on the next claim. Spelled in title case because a board label is furniture
/// a person reads next to `Problem`.
///
/// It also does the finding: Trello claims strictly from `claim_from`'s lists, so a parked
/// card sitting anywhere else is somewhere nothing looks, and the badge rides the card
/// record, which makes "which cards are parked?" one small board read a beat.
const AWAITING_LABEL: &str = "Awaiting Reply";

/// How many badged cards one beat reads in full, from a rotating cursor. A bound, not a
/// limit on how many cards may be parked: the cursor still reaches every one of them
/// within a few beats.
const PARK_SCAN_MAX: usize = 16;

/// The tag every success line wears, naming the vendor family.
pub(crate) const ACTION_TAG: &str = "[trello]";

/// One card taken on as a unit of work.
pub(crate) struct Unit {
    card: Card,
    /// Every field of the card's `trello.Card` handle, read once the claim was won, so the
    /// unit hands over the card as a read of it would.
    fields: CardFields,
    /// Our claim comment id, to delete on lease release.
    claim_id: String,
    /// The full claim-read comment set (the read used to judge the claim). The brief
    /// renders the whole thread from this; the new/prior split and the delivery boundary
    /// are derived from it.
    comments: Vec<Comment>,
    /// The delivery boundary stamped onto this run's `[afkd-ran]` watermark: the newest
    /// comment time this run has accounted for. Fixed at the claim read, so a comment
    /// that arrives mid-run falls strictly after it and reaches the next run.
    delivered_upto: SystemTime,
    /// afkd's own member id, taken from the posted claim's author: the self identity the
    /// brief and the feedback delta key on, and the backstop's last-speaker diff matches.
    self_author: String,
    /// The `claim_from` list the card was claimed from, when it is not the first one
    /// named; `None` for the first. The parked sweep sets it from the list the card sat
    /// in, so a card parked outside every `claim_from` list has `None` too.
    source: Option<Source>,
}

/// One `claim_from` list, resolved for a poll.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    id: String,
    name: String,
}

impl Unit {
    /// The card's short link — the unit's session thread, and the handle a log line
    /// names it by.
    pub(crate) fn thread(&self) -> &str {
        &self.card.short_link
    }

    /// afkd's own member id — the wire unit's `self`.
    pub(crate) fn self_author(&self) -> &str {
        &self.self_author
    }

    /// The claim-journal key afkd keeps this unit under: `trello:<card id>`, the key a read
    /// of the card hands out.
    fn key(&self) -> String {
        read_key(&self.card.id)
    }

    /// What a release of this unit's claim needs.
    fn record(&self) -> ClaimRecord {
        ClaimRecord {
            card_id: self.card.id.clone(),
            claim_id: self.claim_id.clone(),
            list_id: self.source.as_ref().map(|s| s.id.clone()),
        }
    }
}

/// A file the card holds, downloaded to be handed over in the task folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchedFile {
    /// Its name in the task folder.
    pub(crate) name: String,
    /// The url it was linked or attached at, as Trello wrote it.
    pub(crate) url: String,
    /// Where it was written.
    pub(crate) path: PathBuf,
}

/// What a release needs of a claim, which the unit's key no longer carries: the card, the
/// claim comment to delete, and the `claim_from` list the card was claimed from when it is
/// not the first one named, where the reversal returns it.
///
/// Kept by the plugin in memory and, when afkd named a directory for it, in
/// `<state_dir>/claims/<card id>.json`, written before the `poll` reply that hands the
/// unit over and removed once the claim is finished or released.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ClaimRecord {
    pub(crate) card_id: String,
    pub(crate) claim_id: String,
    pub(crate) list_id: Option<String>,
}

/// A claim comment of ours that was given up and could not be deleted: what a later poll
/// needs to delete it.
///
/// Kept, when afkd named a directory for it, in
/// `<state_dir>/dropped-claims/<claim id>.json`, a file to each claim, so the services and
/// pool copies that share the directory need no lock over it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DroppedClaim {
    /// The board of the card, so only a service on that board tries the delete.
    board_id: String,
    card_id: String,
    claim_id: String,
    /// When the claim was given up: nothing renews it after that.
    dropped_at: SystemTime,
}

/// What a release of a key does, as the key and the plugin's records read it.
enum Release {
    /// The claim comment `claim_id` is known: it is deleted, and the card returns to the
    /// list `list_id` names, or the first `claim_from` list.
    Claim(ClaimRecord),
    /// A `trello:` key nothing recorded: the plugin was restarted, or never held the claim.
    Unrecorded { card_id: String },
}

/// One card's finish that never reached the board (ADR-0059): what is still owed, so a
/// later `release` of the key finishes it rather than re-running the agent.
struct PendingFinish {
    /// The journal key the `release` arrives with ([`card_key`]).
    key: String,
    /// The name of the list a give-up returns the card to, for its line.
    returns_to: String,
    /// The card itself: its title for the log lines, its id for every call.
    card: Card,
    /// Whether the [`AWAITING_LABEL`] **badge** a park owes is still unwritten. The badge
    /// is what the next beat's scan re-finds the card by, so a park whose label write
    /// failed is *not* delivered.
    park: bool,
    /// Whether the [`PARK_MARKER`] **owner marker** a park owes is still unposted. A
    /// badged card naming no owner is anyone's, so a park that stopped there is not
    /// delivered either.
    park_marker: bool,
    /// The prior [`PARK_MARKER`] comments the owed marker's post still has to prune,
    /// trimmed to the ids the board has not already dropped — deleting an id twice is a
    /// 404.
    park_priors: Vec<String>,
    /// Whether the claim comment is still on the card, so the lease is still owed.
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

/// The `discuss_with` gate resolved for one poll: afkd's own member id (the tail
/// boundary), whether any author is allowed, and — when not — the allow-list of member
/// ids.
struct DiscussGate {
    self_id: String,
    anyone: bool,
    allowed: HashSet<String>,
}

/// What one claim attempt on one candidate decided.
enum ClaimRound {
    /// We hold the sole live claim, and the unit is built from the very comment read that
    /// judged the race. Boxed because a bare `Unit` is several
    /// hundred bytes against an empty variant.
    Won(Box<Unit>),
    /// A rival's claim out-orders ours. Our claim comment is gone; the next candidate
    /// may be tried.
    Lost,
}

/// What the parked-card scan decided for the whole badged set.
enum ParkScan {
    /// A parked card was answered and re-claimed; this is the beat's unit and
    /// `claim_from` is not read at all.
    Claimed(Box<Unit>),
    /// The scan ran past its budget: the beat ends idle, and the rest waits.
    Spent,
    /// Nothing parked, or nothing answered: fall through to the `claim_from` scan. The
    /// sweep is the one path that takes an answered parked card back, and the list scan
    /// steps over an unanswered one whoever parked it. Carries afkd's own member id as
    /// the sweep resolved it, for that scan's reply test: `None` when nothing was
    /// badged, so nothing was resolved.
    Nothing(Option<String>),
}

/// Who this kind is, as `hello` says: on the **board** (`owner`, the per-process string
/// the claim comment carries) and in the **config** (`service`, plus `roster` — every
/// service the daemon runs, so a [`PARK_MARKER`] naming a service that is gone reads as
/// orphaned rather than as someone else's live work).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    /// This afkd process's claim owner, carried on the claim and watermark comments.
    pub(crate) owner: String,
    /// The configured service, instance suffix stripped.
    pub(crate) service: String,
    /// Every service the daemon runs.
    pub(crate) roster: Vec<String>,
}

/// The `intake` kind's vendor half: the board seam, the intake gates, the comment-lock
/// claim and the brief.
pub(crate) struct TrelloUnits {
    board: Box<dyn BoardClient>,
    board_id: String,
    /// The source lists new work is claimed from, in the order written.
    claim_from: Vec<String>,
    /// The members one of whom a card must be on, when set.
    only_members: Option<Vec<MemberRef>>,
    /// The labels a card must carry every one of, when set.
    only_labels: Option<Vec<String>>,
    /// The labels a card carrying any of is never claimed.
    skip_labels: Vec<String>,
    /// The `trello.Account` every slot is passed, sent with each unit as `args.account`.
    account: Value,
    discuss_with: Option<DiscussWith>,
    min_age: Duration,
    settle: Duration,
    claim_lifetime: Duration,
    /// The credentials the run's environment carries.
    api_key: String,
    token: String,
    /// This process's claim owner identity.
    owner: String,
    /// The configured service: the name written onto a parked card's [`PARK_MARKER`],
    /// and the one the parked sweep compares a marker against.
    service: String,
    /// Every service the daemon runs: the sweep's test for "is the service that parked
    /// this card still here?".
    roster: Vec<String>,
    /// Where the next beat's badged-card sweep resumes, so a badged set larger than
    /// [`PARK_SCAN_MAX`] is covered across consecutive beats. Taken modulo the set's
    /// length each beat, so cards leaving or joining it can never index out of range.
    park_cursor: Mutex<usize>,
    /// Finishes this process could not deliver, drained by
    /// [`release_stale`](Self::release_stale). A `Vec`, not a map: empty in the steady
    /// state, and its insertion order is what bounds it.
    pending: Mutex<Vec<PendingFinish>>,
    /// The current call's deadline, `None` between calls: the poll's scan reads it for
    /// its claim reserve.
    call_deadline: Mutex<Option<Instant>>,
    /// The plugin's own directory, when afkd named one: where a claim's record outlives the
    /// process.
    state_dir: Option<PathBuf>,
    /// The claims this process holds, by card id: what a release of the card's key needs.
    records: Mutex<BTreeMap<String, ClaimRecord>>,
    /// The dropped claims that no file holds: there is no `state_dir`, or the write failed.
    dropped: Mutex<Vec<DroppedClaim>>,
}

impl TrelloUnits {
    /// The vendor half for `cfg`, talking to the board through `board`, as `id`, keeping
    /// each claim's record in `state_dir` too when there is one.
    pub(crate) fn new(
        board: Box<dyn BoardClient>,
        cfg: &BoardConfig,
        id: Identity,
        state_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            state_dir,
            records: Mutex::new(BTreeMap::new()),
            dropped: Mutex::new(Vec::new()),
            board,
            board_id: cfg.board_id.clone(),
            claim_from: cfg.claim_from.clone(),
            only_members: cfg.only_members.clone(),
            only_labels: cfg.only_labels.clone(),
            skip_labels: cfg.skip_labels.clone(),
            account: cfg.account(),
            discuss_with: cfg.discuss_with.clone(),
            min_age: cfg.min_age,
            settle: CLAIM_SETTLE,
            claim_lifetime: CLAIM_LIFETIME,
            api_key: cfg.api_key.clone(),
            token: cfg.token.clone(),
            owner: id.owner,
            service: id.service,
            roster: id.roster,
            park_cursor: Mutex::new(0),
            pending: Mutex::new(Vec::new()),
            call_deadline: Mutex::new(None),
        }
    }

    /// The plugin's own directory, when afkd named one: where a claim's record and a card's
    /// files outlive the process.
    pub(crate) fn state_dir(&self) -> Option<&Path> {
        self.state_dir.as_deref()
    }

    /// Post `text`, a comment of the kind's own, on `card`, once: one Trello does not take
    /// is said in one line naming the card and the comment, and lost. Whether it landed.
    pub(crate) fn post_note(&self, card: &Card, text: &str, diag: &dyn Diag) -> bool {
        match self.board.post_comment(&card.id, text) {
            Ok(_) => true,
            Err(e) => {
                diag.err(&lost_line(card, text, &e));
                false
            }
        }
    }

    /// The file holding the record of the claim on card `card_id`, when there is a
    /// directory for it.
    fn record_path(&self, card_id: &str) -> Option<PathBuf> {
        let dir = self.state_dir.as_ref()?;
        Some(
            dir.join("claims")
                .join(format!("{}.json", sanitize(card_id))),
        )
    }

    /// Keep `record`, in memory and in its file. A write that fails is diagnosed, and the
    /// record stays in memory: the claim goes on, and only a restart would miss it.
    fn keep_record(&self, record: ClaimRecord, diag: &dyn Diag) {
        if let Some(path) = self.record_path(&record.card_id) {
            if let Err(e) = write_json(&path, &record) {
                diag.err(&format_args!(
                    "cannot record the claim on card {} in {}: {e}",
                    record.card_id,
                    path.display()
                ));
            }
        }
        lock(&self.records).insert(record.card_id.clone(), record);
    }

    /// The record of the claim on card `card_id`: the one in memory, else the one a process
    /// before this left in the plugin's directory. A file that cannot be read as a record is
    /// diagnosed and read as none.
    fn record_of(&self, card_id: &str, diag: &dyn Diag) -> Option<ClaimRecord> {
        if let Some(record) = lock(&self.records).get(card_id) {
            return Some(record.clone());
        }
        let path = self.record_path(card_id)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                diag.err(&format_args!("cannot read {}: {e}", path.display()));
                return None;
            }
        };
        match serde_json::from_slice::<ClaimRecord>(&bytes) {
            Ok(record) if record.card_id == card_id => Some(record),
            Ok(_) => {
                diag.err(&format_args!(
                    "{} records a claim on another card",
                    path.display()
                ));
                None
            }
            Err(e) => {
                diag.err(&format_args!(
                    "cannot read {} as a claim: {e}",
                    path.display()
                ));
                None
            }
        }
    }

    /// Forget the record of the claim on card `card_id`, in memory and in its file.
    fn forget_record(&self, card_id: &str, diag: &dyn Diag) {
        lock(&self.records).remove(card_id);
        if let Some(path) = self.record_path(card_id) {
            remove_file(&path, diag);
        }
    }

    /// The folder the dropped claims are filed in, when there is a directory for it.
    fn dropped_dir(&self) -> Option<PathBuf> {
        Some(self.state_dir.as_ref()?.join("dropped-claims"))
    }

    /// The file holding the dropped claim `claim_id`, when there is a directory for it.
    fn dropped_path(&self, claim_id: &str) -> Option<PathBuf> {
        Some(
            self.dropped_dir()?
                .join(format!("{}.json", sanitize(claim_id))),
        )
    }

    /// Remember `claim` for a later poll to delete: in a file of its own, else in memory,
    /// where only a restart would lose it. A write that fails is diagnosed.
    fn remember_dropped(&self, claim: DroppedClaim, diag: &dyn Diag) {
        if let Some(path) = self.dropped_path(&claim.claim_id) {
            match write_json(&path, &claim) {
                Ok(()) => return,
                Err(e) => diag.err(&format_args!(
                    "cannot remember the claim on card {} in {}: {e}",
                    claim.card_id,
                    path.display()
                )),
            }
        }
        lock(&self.dropped).push(claim);
    }

    /// Every dropped claim still remembered: those held in memory, and those filed in the
    /// plugin's directory, by this process, an earlier one or a sibling.
    fn dropped_claims(&self, diag: &dyn Diag) -> Vec<DroppedClaim> {
        let mut claims = lock(&self.dropped).clone();
        let Some(dir) = self.dropped_dir() else {
            return claims;
        };
        match std::fs::read_dir(&dir) {
            Ok(entries) => claims.extend(
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                    .filter_map(|path| read_dropped(&path, diag)),
            ),
            // No claim was ever dropped.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => diag.err(&format_args!("cannot read {}: {e}", dir.display())),
        }
        claims
    }

    /// Forget the dropped claim `claim`, in memory and in its file.
    fn forget_dropped(&self, claim: &DroppedClaim, diag: &dyn Diag) {
        lock(&self.dropped).retain(|held| held.claim_id != claim.claim_id);
        if let Some(path) = self.dropped_path(&claim.claim_id) {
            remove_file(&path, diag);
        }
    }

    /// Try again to delete each dropped claim, by the id of its comment, so no other claim
    /// can be hit. One that is deleted, or already gone, is forgotten, and so is one dropped
    /// longer ago than the claim lifetime: nothing renewed it since, so it holds nothing by
    /// now. One on another board is left to the service on that board. A board that does not
    /// answer ends the round, and only the round: the rest waits for the next poll.
    fn delete_dropped(&self, diag: &dyn Diag) {
        for claim in self.dropped_claims(diag) {
            if age_of(claim.dropped_at) > self.claim_lifetime {
                self.forget_dropped(&claim, diag);
                continue;
            }
            if claim.board_id != self.board_id {
                continue;
            }
            match self.board.delete_comment(&claim.card_id, &claim.claim_id) {
                Ok(()) => self.forget_dropped(&claim, diag),
                Err(e) if is_gone(&e) => self.forget_dropped(&claim, diag),
                Err(e) => {
                    diag.err(&e);
                    if matches!(e, BoardError::Transport { .. }) {
                        return;
                    }
                }
            }
        }
    }

    /// Set (or, with `None`, clear) the current call's deadline: kept for the poll's
    /// claim reserve, and handed to the board, which clips every request to it.
    pub(crate) fn set_call_deadline(&self, deadline: Option<Instant>) {
        *lock(&self.call_deadline) = deadline;
        self.board.set_call_deadline(deadline);
    }

    /// Resolve the `discuss_with` gate's identities once per poll: afkd's own member id
    /// (the tail boundary), and — for a member allow-list — each named member resolved to
    /// an id, with self always removed. `None` when the gate is unset (no resolves, no
    /// comment reads). A member that does not resolve propagates as a `BoardError`.
    fn resolve_discuss_gate(&self) -> Result<Option<DiscussGate>, BoardError> {
        let Some(dw) = &self.discuss_with else {
            return Ok(None);
        };
        let self_id = self
            .board
            .resolve_member(&self.board_id, &MemberRef::SelfMember)?;
        let (anyone, mut allowed) = match dw {
            DiscussWith::Anyone => (true, HashSet::new()),
            DiscussWith::Members(refs) => {
                let mut set = HashSet::new();
                for who in refs {
                    set.insert(self.board.resolve_member(&self.board_id, who)?);
                }
                (false, set)
            }
        };
        // Self is never an allowed author, however it was named — afkd must not answer
        // itself.
        allowed.remove(&self_id);
        Ok(Some(DiscussGate {
            self_id,
            anyone,
            allowed,
        }))
    }

    /// The parked-card sweep, run **ahead of** the `claim_from` resolves on every beat: ask
    /// the board which of its open cards carry [`AWAITING_LABEL`], and re-claim the first
    /// one a human has answered — wherever on the board it sits.
    ///
    /// The reply test is the feedback delta ([`feedback_comments`] against
    /// [`feedback_boundary`]), so afkd's own tail comments cannot re-arm a card, and
    /// neither can comments a run already answered, whatever watermark the card carries:
    /// only a human comment after afkd's question does. Only `skip_labels` is re-applied:
    /// `only_labels`, `only_members` and `min_age` were passed at the first claim,
    /// while `skip_labels` is a human's live veto.
    ///
    /// A card's [`PARK_MARKER`] names who parked it, and only that service resumes it
    /// ([`parked_elsewhere`](Self::parked_elsewhere)); a card naming a service off the
    /// roster is an orphan, taken over with one narrated line.
    ///
    /// This is the one path that takes an answered parked card back: the `claim_from`
    /// scan that follows steps over an unanswered one, whoever parked it. The scan hands
    /// that scan the self member id it resolved ([`ParkScan::Nothing`]), so a poll makes
    /// no second `/members/me` call.
    ///
    /// A card claimed here goes back, on a put-back, to the list it sat in when that is
    /// one of `claim_from`'s, and otherwise to the first
    /// ([`sweep_source`](Self::sweep_source)).
    fn scan_parked(
        &self,
        diag: &dyn Diag,
        clock: &dyn Clock,
        budget: &ScanBudget,
    ) -> Result<ParkScan, BoardError> {
        let badged: Vec<String> = self
            .board
            .board_cards(&self.board_id)?
            .into_iter()
            .filter(|c| c.labels.iter().any(|l| l == AWAITING_LABEL))
            .map(|c| c.id)
            .collect();
        if badged.is_empty() {
            return Ok(ParkScan::Nothing(None));
        }
        // afkd's own member id, resolved **lazily** — only once something is badged,
        // which is what keeps the idle beat at exactly one added request. Without it
        // `is_afkd` would degrade to control-markers-only, and the agent's own question
        // would read as a human reply and re-arm the card against itself.
        let me = self
            .board
            .resolve_member(&self.board_id, &MemberRef::SelfMember)?;
        // A rotating window over the badged set, so a hundred unanswered questions cost
        // a bounded number of card reads per beat and are still all reached across
        // consecutive beats.
        let take = badged.len().min(PARK_SCAN_MAX);
        let start = {
            let mut cursor = lock(&self.park_cursor);
            let start = *cursor % badged.len();
            *cursor = start + take;
            start
        };
        // The `claim_from` lists, resolved once a card is about to be taken, and then
        // once per scan however many claim races it loses.
        let mut sources = None;
        for step in 0..take {
            if budget.spent() {
                return Ok(ParkScan::Spent);
            }
            let card_id = &badged[(start + step) % badged.len()];
            let full = match self.board.read_card(card_id) {
                Ok(Some(card)) => card,
                // Archived or deleted between the board read and this one.
                Ok(None) => continue,
                // One card's read failing is not the poll failing: it stays badged and
                // is retried on a later beat.
                Err(e) => {
                    diag.err(&e);
                    continue;
                }
            };
            if self.skip_labels.iter().any(|l| full.labels.contains(l)) {
                continue;
            }
            let source = {
                let comments = full.comments.as_deref().unwrap_or_default();
                // Someone already has this card in hand — including a park whose badge
                // outlived its own claim release.
                if has_live_claim(comments, self.claim_lifetime) {
                    continue;
                }
                // Nobody has answered yet: leave it alone.
                if feedback_comments(comments, &me).is_empty() {
                    continue;
                }
                // Theirs, and they are still here: sweep past it, silently.
                if self.parked_elsewhere(comments) {
                    continue;
                }
                // Ahead of the reserve check, as the main scan resolves before it reads:
                // the check below still guards the claim post, and a failed resolve has
                // narrated and posted nothing.
                let source = self.sweep_source(&full, &mut sources)?;
                // Too little of the call is left to see a claim through: the card waits
                // for the next beat, with nothing posted on it.
                if budget.claim_reserve_short() {
                    return Ok(ParkScan::Spent);
                }
                // What is left is ours, unmarked, or orphaned — and the last of those
                // narrates, on the beat the card is actually taken over.
                if let Some(line) = self.orphan_takeover(&full, comments) {
                    diag.narrate(&line);
                }
                source
            };
            // Routed through the ordinary claim, which takes the badge off and hands back
            // an ordinary fresh unit — whose `on_claim` afkd runs, as for any other.
            match self.attempt_claim(full, source.as_ref(), diag, clock)? {
                ClaimRound::Won(unit) => return Ok(ParkScan::Claimed(unit)),
                ClaimRound::Lost => continue,
            }
        }
        Ok(ParkScan::Nothing(Some(me)))
    }

    /// The `claim_from` list a card the sweep claims returns to: the later list it sits
    /// in, or `None` — the key's default, the first list — for a card in the first list,
    /// in no `claim_from` list, or in a list the board did not name. A lone `claim_from`
    /// resolves nothing, since its answer is always the first list. `sources` caches the
    /// resolve for the rest of the scan.
    fn sweep_source(
        &self,
        card: &Card,
        sources: &mut Option<Vec<Source>>,
    ) -> Result<Option<Source>, BoardError> {
        if self.claim_from.len() < 2 {
            return Ok(None);
        }
        let sources = match sources {
            Some(sources) => sources,
            None => sources.insert(self.sources()?),
        };
        Ok(sources
            .iter()
            .skip(1)
            .find(|source| source.id == card.list_id)
            .cloned())
    }

    /// Every `claim_from` name resolved to its list, in the order named. An unknown name
    /// fails with the board's `no list named` error.
    fn sources(&self) -> Result<Vec<Source>, BoardError> {
        self.claim_from
            .iter()
            .map(|name| {
                Ok(Source {
                    id: self.board.resolve_list(&self.board_id, name)?,
                    name: name.clone(),
                })
            })
            .collect()
    }

    /// Whether a parked card is **another live service's**: its newest [`PARK_MARKER`]
    /// names a configured service this daemon runs that is not us. `false` for a card
    /// that is anyone's: an **unmarked** one, **our own** (at the granularity of the
    /// configured service, so a pool copy resumes what its base asked), and one naming a
    /// service **absent from the roster** — orphaned, which the caller narrates through
    /// [`orphan_takeover`](Self::orphan_takeover).
    fn parked_elsewhere(&self, comments: &[Comment]) -> bool {
        let Some(owner) = park_owner(comments) else {
            return false;
        };
        let owner = instance_base(owner).unwrap_or(owner);
        owner != self.service && self.roster.iter().any(|s| s == owner)
    }

    /// The handover line owed for a parked card this service is about to take over from
    /// a parker the config no longer runs — `None` when nothing is owed. Called only
    /// where [`parked_elsewhere`](Self::parked_elsewhere) answered `false`.
    fn orphan_takeover(&self, card: &Card, comments: &[Comment]) -> Option<String> {
        let owner = park_owner(comments)?;
        let owner = instance_base(owner).unwrap_or(owner);
        (owner != self.service).then(|| orphan_line(card, owner))
    }

    /// Claim the next card via the comment lock: the parked sweep first, then the source
    /// lists in the order `claim_from` names them, and in each the first card that passes
    /// every gate and wins its claim race. Every name resolves before any list is read, so
    /// a name the board lacks fails the poll even while an earlier list holds work.
    ///
    /// Unset gates resolve nothing and read no comments, so the default path asks the
    /// board exactly what it always did. The gates run strictly before the claim comment
    /// is posted, so a skipped card is never commented on. A card carrying a live
    /// `[afkd-claim]` is someone's work in flight and is stepped over; a badged card
    /// nobody has answered since its park is stepped over too, silently and whoever
    /// parked it, this service included: the sweep is the one path that takes an
    /// answered parked card back. A badged card another live service parked is stepped
    /// over as well. A race lost despite that does not end the poll: the scan resumes at
    /// the next candidate.
    ///
    /// The whole scan runs under [`ScanBudget`]: past it, the beat ends idle and the rest
    /// of the list waits for the next poll. So it does, before a claim is posted, once
    /// less than [`CLAIM_RESERVE`](crate::common::CLAIM_RESERVE) of the call's budget is
    /// left, and before a later list is read. A claim already under way always finishes.
    ///
    /// Ahead of the scan and outside its budget, so a slow delete takes nothing from it, the
    /// claims an earlier delete failed on are tried again
    /// ([`delete_dropped`](Self::delete_dropped)): a card one of them held can be claimed by
    /// this same poll.
    pub(crate) fn try_claim_next(
        &self,
        diag: &dyn Diag,
        clock: &dyn Clock,
    ) -> Result<Option<Unit>, BoardError> {
        self.delete_dropped(diag);
        let budget = ScanBudget::start(clock, diag, *lock(&self.call_deadline));
        // Parked work first: a card whose question a human has answered is more due than
        // anything queued behind it. Nothing badged falls straight through, one board
        // read the poorer.
        // The sweep's own member id rides along, so the reply test below costs no second
        // `/members/me`; it is `None` when nothing was badged, and then resolved lazily.
        let mut me = match self.scan_parked(diag, clock, &budget)? {
            ParkScan::Claimed(unit) => return Ok(Some(*unit)),
            ParkScan::Spent => return Ok(None),
            ParkScan::Nothing(me) => me,
        };
        let sources = self.sources()?;
        // Each gate's identities, resolved once per poll and never per card or per list:
        // after the first list read, where a lone list has always asked for them.
        let mut gates = None;
        for (at, source) in sources.iter().enumerate() {
            if at > 0 && budget.spent() {
                return Ok(None);
            }
            let cards = self.board.list_cards(&source.id)?;
            let (only_members, discuss) = match &gates {
                Some(gates) => gates,
                None => gates.insert(self.resolve_gates()?),
            };
            // The first list is the key's default, so only a later one rides in it.
            let source = (at > 0).then_some(source);
            for card in cards {
                if budget.spent() {
                    return Ok(None);
                }
                // Any one of `only_members` on the card is enough.
                if let Some(member_ids) = only_members {
                    if !card.members.iter().any(|m| member_ids.contains(m)) {
                        continue;
                    }
                }
                // Skip first: a card carrying any excluded label is skipped regardless of
                // the other gates, so skip wins over `only_labels`.
                if self.skip_labels.iter().any(|l| card.labels.contains(l)) {
                    continue;
                }
                // Every one of `only_labels` must be on the card.
                if let Some(labels) = &self.only_labels {
                    if !labels.iter().all(|l| card.labels.contains(l)) {
                        continue;
                    }
                }
                // Is this card parked? Read off the free `card.labels`, and the gate on
                // everything the ownership rule below costs.
                let badged = card.labels.iter().any(|l| l == AWAITING_LABEL);
                // The only gate that reads a clock: a card younger than `min_age` is
                // skipped this poll. Above the `discuss_with` arm, which costs a comment
                // read.
                if !self.min_age.is_zero() {
                    let created_at = match card.created_at {
                        Some(t) => t,
                        None => self.board.card_created_at(&card.id)?,
                    };
                    if age_of(created_at) < self.min_age {
                        continue;
                    }
                }
                // The comments the remaining gates read: free when the board nested them,
                // and otherwise fetched only for a gate that needs the whole thread —
                // `discuss_with`, and the ownership rule on a *badged* card.
                let fetched;
                let comments: Option<&[Comment]> =
                    match (&card.comments, discuss.is_some() || badged) {
                        (Some(nested), _) => Some(nested.as_slice()),
                        (None, true) => {
                            fetched = self.board.card_comments(&card.id)?;
                            Some(&fetched)
                        }
                        (None, false) => None,
                    };
                // Someone holds this card's lease: step over it.
                if comments.is_some_and(|cs| has_live_claim(cs, self.claim_lifetime)) {
                    continue;
                }
                // Parked, and somebody else's: leave the badge on it, silently.
                if badged && comments.is_some_and(|cs| self.parked_elsewhere(cs)) {
                    continue;
                }
                // Parked and nobody has answered since: whoever parked it, it waits for a
                // reply, as the sweep leaves it. The sweep takes it back once answered.
                if badged {
                    if let Some(cs) = comments {
                        let me = match &me {
                            Some(me) => me,
                            None => me.insert(
                                self.board
                                    .resolve_member(&self.board_id, &MemberRef::SelfMember)?,
                            ),
                        };
                        if feedback_comments(cs, me).is_empty() {
                            continue;
                        }
                    }
                }
                if let (Some(gate), Some(cs)) = (discuss, comments) {
                    if !discuss_tail_passes(cs, gate) {
                        continue;
                    }
                }
                // The gates' own reads may have spent the reserve: post nothing this late.
                if budget.claim_reserve_short() {
                    return Ok(None);
                }
                // A parked card whose parker this config no longer runs falls free here
                // too, so the takeover narrates here too — the sweep's line.
                if badged {
                    if let Some(line) = comments.and_then(|cs| self.orphan_takeover(&card, cs)) {
                        diag.narrate(&line);
                    }
                }
                match self.attempt_claim(card, source, diag, clock)? {
                    ClaimRound::Won(unit) => return Ok(Some(*unit)),
                    // Someone else won this card; try the next candidate.
                    ClaimRound::Lost => continue,
                }
            }
        }
        Ok(None)
    }

    /// The intake gates' identities for one poll: the member ids `only_members` names,
    /// each resolved once, and the resolved `discuss_with` gate.
    fn resolve_gates(&self) -> Result<(Option<HashSet<String>>, Option<DiscussGate>), BoardError> {
        let only_members = match &self.only_members {
            None => None,
            Some(members) => Some(
                members
                    .iter()
                    .map(|who| self.board.resolve_member(&self.board_id, who))
                    .collect::<Result<HashSet<_>, _>>()?,
            ),
        };
        Ok((only_members, self.resolve_discuss_gate()?))
    }

    /// Race one candidate for the comment lock: post a claim, settle so a rival's earlier
    /// claim has time to be seen, re-read the thread, and win only as the single earliest
    /// still-live claim ([`won_claim`]).
    ///
    /// The win takes the park badge and owner marker off a card that carried them, reads
    /// every field of the card's handle — after that, so the handle is the card as it now
    /// is, and a read of it by `trello.cards` is `==` — then narrates and records the claim
    /// ([`keep_record`](Self::keep_record)); afkd runs `on_claim` once this poll's reply hands
    /// the unit over. A failed re-read, or a failed read of the handle, is a board fault, not
    /// a lost round: our claim is released and the error propagates.
    fn attempt_claim(
        &self,
        card: Card,
        source: Option<&Source>,
        diag: &dyn Diag,
        clock: &dyn Clock,
    ) -> Result<ClaimRound, BoardError> {
        let claim = self
            .board
            .post_comment(&card.id, &claim_text(&self.owner))?;
        // afkd's own member id: the claim is one afkd authored, so its author is exactly
        // the self identity, with no extra `/members/me` round-trip.
        let self_author = claim.author.clone();
        clock.sleep(self.settle);
        let mut comments = match self.board.card_comments(&card.id) {
            Ok(c) => c,
            Err(e) => {
                self.drop_claim(&card.id, &claim.id, diag);
                return Err(e);
            }
        };
        if !won_claim(&claim_markers(&comments), &claim.id, self.claim_lifetime) {
            self.drop_claim(&card.id, &claim.id, diag);
            return Ok(ClaimRound::Lost);
        }
        // The card is being worked, so it is no longer waiting on anyone: take the badge
        // off, and the owner marker with it — a marker exists only while the badge does.
        // Best-effort: the claim is won either way.
        let badged = card.labels.iter().any(|l| l == AWAITING_LABEL);
        let mut badge_removed = false;
        if badged {
            match self
                .board
                .remove_label(&self.board_id, &card.id, AWAITING_LABEL)
            {
                Ok(()) => badge_removed = true,
                Err(e) => diag.err(&e),
            }
            let mut removed = Vec::new();
            for prior in comments.iter().filter(|c| is_park(&c.text)) {
                match self.board.delete_comment(&card.id, &prior.id) {
                    Ok(()) => removed.push(prior.id.clone()),
                    Err(e) => diag.err(&e),
                }
            }
            // Keep the snapshot honest: `finish`'s park prune walks it, and a marker left
            // in it after the board dropped it would be deleted a second time — a 404.
            comments.retain(|c| !removed.contains(&c.id));
        }
        // Every field of the card's handle, as the card is now: after the badge is off and
        // the claim comment is on, so a read of the card a moment later is the same.
        let mut fields = match self.board.card_handle(&card.id) {
            Ok(fields) => fields,
            Err(e) => {
                self.give_back(&card.id, &claim.id, badge_removed, diag);
                return Err(e);
            }
        };
        // The description and every comment, in files of their own: the handle names them,
        // and the run is handed them beside its brief. The claim's own read is one window of
        // the newest thousand, so the file's comments are read on to the oldest.
        if let Some(state_dir) = &self.state_dir {
            let written = self.board.every_card_comment(&card.id).and_then(|all| {
                card_files::write(state_dir, &card.id, &mut fields, &all).map_err(|reason| {
                    BoardError::File {
                        stage: "write card files",
                        reason,
                    }
                })
            });
            if let Err(e) = written {
                self.give_back(&card.id, &claim.id, badge_removed, diag);
                return Err(e);
            }
        }
        diag.narrate(&claimed_line(&card));
        // The feedback delta and the delivery boundary, computed once from the read that
        // judged the claim, so a comment arriving mid-run lands after the boundary.
        let feedback = feedback_comments(&comments, &self_author);
        let delivered = delivered_upto(&comments, &self_author, &feedback);
        let unit = Unit {
            card,
            fields,
            claim_id: claim.id,
            comments,
            delivered_upto: delivered,
            self_author,
            source: source.cloned(),
        };
        // Recorded before the unit is handed over: from here a release of its key finds the
        // claim comment and the list it came from, across a restart too.
        self.keep_record(unit.record(), diag);
        Ok(ClaimRound::Won(Box::new(unit)))
    }

    /// Give a claim this poll won back, as a fault after the win does: the claim comment
    /// goes, and the park badge a win took off goes back on (`badge_removed`), so the card is
    /// as it was found and the next beat's sweep finds a parked card by it. Best-effort but
    /// not silent.
    fn give_back(&self, card_id: &str, claim_id: &str, badge_removed: bool, diag: &dyn Diag) {
        self.drop_claim(card_id, claim_id, diag);
        if badge_removed {
            if let Err(e) = self
                .board
                .add_label(&self.board_id, card_id, AWAITING_LABEL)
            {
                diag.err(&e);
            }
        }
    }

    /// Delete a claim comment of ours that is not to be kept: one a poll posted and gives
    /// up, a unit's that [`hand_back`](Self::hand_back) returns, or the one
    /// [`release_stale`](Self::release_stale) reverses. One that cannot be deleted is
    /// remembered for a later poll. Best-effort but not silent.
    fn drop_claim(&self, card_id: &str, claim_id: &str, diag: &dyn Diag) {
        if let Err(e) = self.board.delete_comment(card_id, claim_id) {
            diag.err(&e);
            if !is_gone(&e) {
                let claim = DroppedClaim {
                    board_id: self.board_id.clone(),
                    card_id: card_id.to_string(),
                    claim_id: claim_id.to_string(),
                    dropped_at: SystemTime::now(),
                };
                self.remember_dropped(claim, diag);
            }
        }
    }

    /// On the `discuss_with` path, guarantee afkd is the last speaker after a turn:
    /// re-read the card's comments and, if no comment authored by afkd this turn is new,
    /// post one backstop comment. The diff keys on comment id + author, so an attempt
    /// marker afkd posted *does* count as speaking and a human straggler does *not*. If
    /// the re-read fails, post anyway — a rare redundant comment beats the re-fire loop.
    /// A backstop Trello does not take is said and lost ([`post_note`](Self::post_note)).
    fn post_backstop_if_silent(
        &self,
        unit: &Unit,
        outcome: UnitOutcome,
        facts: &Facts,
        diag: &dyn Diag,
    ) {
        let spoke = match self.board.card_comments(&unit.card.id) {
            Ok(after) => {
                let before_ids: HashSet<&str> =
                    unit.comments.iter().map(|c| c.id.as_str()).collect();
                after
                    .iter()
                    .any(|c| c.author == unit.self_author && !before_ids.contains(c.id.as_str()))
            }
            Err(e) => {
                diag.err(&e);
                false
            }
        };
        if !spoke {
            self.post_note(&unit.card, &backstop_text(outcome, facts), diag);
        }
    }

    /// Remember a finish this process could not deliver, for
    /// [`release_stale`](Self::release_stale) to replay. Past [`PENDING_MAX`] the oldest
    /// goes.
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

    /// One beat's attempt at an owed finish: the park badge, then the owner marker, then
    /// the lease release — `finish`'s order, so a partial delivery resumes rather than
    /// restarts. `Some(true)` when everything landed, `Some(false)` when something is
    /// still owed and kept for the next beat, and `None` once the board has refused what
    /// is owed, or not taken it for [`RETRY_FOR`] — the entry is dropped and the caller
    /// falls through to the crash-victim reversal.
    ///
    /// A claim the board says is already gone (404) is released: a release whose reply
    /// was lost may well have landed, and reversing the card for it would undo the moves
    /// its post-run slot asked for.
    fn retry_pending(
        &self,
        mut owed: PendingFinish,
        claim_id: &str,
        now: Instant,
        diag: &dyn Diag,
    ) -> Option<bool> {
        // This beat's last failure: what a give-up names, and whether a retry can help.
        let mut failed: Option<BoardError> = None;
        let mut fail = |e: BoardError| {
            diag.err(&e);
            failed = Some(e);
        };
        if owed.park {
            match self
                .board
                .add_label(&self.board_id, &owed.card.id, AWAITING_LABEL)
            {
                Ok(()) => {
                    diag.narrate(&parked_line(&owed.card));
                    owed.park = false;
                }
                Err(e) => fail(e),
            }
        }
        // The owner marker, before the release and not gated on the badge — `finish`'s
        // order exactly.
        if owed.park_marker {
            match self
                .board
                .post_comment(&owed.card.id, &park_text(&self.service))
            {
                Ok(_) => {
                    owed.park_marker = false;
                    self.prune_park_priors(&owed.card.id, &mut owed.park_priors, diag);
                }
                Err(e) => fail(e),
            }
        }
        let owed_before_release = owed.park || owed.park_marker;
        if !owed_before_release && owed.release {
            match self.board.delete_comment(&owed.card.id, claim_id) {
                Err(e) if !is_gone(&e) => fail(e),
                _ => {
                    diag.narrate(&released_line(&owed.card));
                    owed.release = false;
                }
            }
        }
        if !owed_before_release && !owed.release {
            return Some(true);
        }
        let refused = failed.as_ref().is_some_and(|e| !transient(e));
        if refused || now >= owed.since + RETRY_FOR {
            let why = failed.map_or_else(String::new, |e| format!(" — {e}"));
            diag.err(&format_args!(
                "giving up on the finish for {} after {}: {} still owed{why}; returning it to \
                 \"{}\"",
                named(&owed.card),
                span(now.saturating_duration_since(owed.since)),
                owed.what(),
                owed.returns_to
            ));
            return None;
        }
        self.remember_pending(owed);
        Some(false)
    }

    /// Delete the prior [`PARK_MARKER`] comments a just-posted marker supersedes, leaving
    /// in `priors` exactly the ids the board still carries. Best-effort: [`park_owner`]
    /// reads the newest, and the fresh one always is.
    fn prune_park_priors(&self, card_id: &str, priors: &mut Vec<String>, diag: &dyn Diag) {
        priors.retain(|id| match self.board.delete_comment(card_id, id) {
            Ok(()) => false,
            Err(e) => {
                diag.err(&e);
                true
            }
        });
    }

    /// Finish, or reverse, a claim named by a whole journal key — the `release` call.
    ///
    /// **The finish is still owed** (a `held` finish): replay it — an owed park badge,
    /// the owner marker, the lease release. Full success is
    /// `Some(true)`; anything left is kept and `Some(false)`, until the board refuses it
    /// or [`RETRY_FOR`] has gone by — after which the card takes the reversal below.
    ///
    /// **Otherwise it is a crash victim**, or a unit whose `on_claim` failed (a live unit
    /// handed back unrun goes to [`hand_back`](Self::hand_back) instead): prune the
    /// `[afkd-claim]` comment and move the card back to the **bottom** of the list it was
    /// claimed from — the first `claim_from` list for a claim that names none — so a
    /// repeatedly-crashing card cannot starve the queue head. Best-effort: a board
    /// failure is diagnosed and the key still released, so a persistently-failing board
    /// cannot loop the reap.
    ///
    /// The claim comment and the list come from the key's record ([`ClaimRecord`]), or from
    /// the key itself when an older release journaled it as `card#claim[#list]`. A `trello:`
    /// key with no record — the plugin was restarted and its directory holds none — is
    /// released by [`release_unrecorded`](Self::release_unrecorded).
    ///
    /// `None` for a key that is none of these, which names nothing releasable.
    pub(crate) fn release_stale(&self, key: &str, now: Instant, diag: &dyn Diag) -> Option<bool> {
        let release = self.release_of(key, diag)?;
        let record = match release {
            Release::Claim(record) => record,
            Release::Unrecorded { card_id } => {
                self.release_unrecorded(&card_id, diag);
                return Some(true);
            }
        };
        if let Some(owed) = self.take_pending(key) {
            if let Some(verdict) = self.retry_pending(owed, &record.claim_id, now, diag) {
                if verdict {
                    self.forget_record(&record.card_id, diag);
                }
                return Some(verdict);
            }
        }
        self.drop_claim(&record.card_id, &record.claim_id, diag);
        self.move_back(&record.card_id, record.list_id.as_deref(), diag);
        self.forget_record(&record.card_id, diag);
        Some(true)
    }

    /// Give back a unit nothing ran on, which afkd handed back before its run: its claim
    /// comment is deleted and the card keeps its list and its place. The one card moved is
    /// one the sweep claimed outside every `claim_from` list: it goes to the bottom of the
    /// first, since its badge is off and nothing else would find it. Best-effort but not
    /// silent.
    pub(crate) fn hand_back(&self, unit: &Unit, diag: &dyn Diag) {
        self.drop_claim(&unit.card.id, &unit.claim_id, diag);
        if !self.claim_from.contains(&unit.fields.list) {
            self.move_back(&unit.card.id, None, diag);
        }
        self.forget_record(&unit.card.id, diag);
    }

    /// What the release of `key` does: the claim its record names, the claim an older
    /// release's key names, or — for a `trello:` key with no record — the pruning rule.
    fn release_of(&self, key: &str, diag: &dyn Diag) -> Option<Release> {
        if let Some(card_id) = parse_read_key(key) {
            return Some(match self.record_of(card_id, diag) {
                Some(record) => Release::Claim(record),
                None => Release::Unrecorded {
                    card_id: card_id.to_string(),
                },
            });
        }
        let (card_id, claim_id, list_id) = split_card_key(key)?;
        Some(Release::Claim(ClaimRecord {
            card_id: card_id.to_string(),
            claim_id: claim_id.to_string(),
            list_id: list_id.map(str::to_string),
        }))
    }

    /// Move card `card_id` to the bottom of `list_id`, or of the first `claim_from` list when
    /// there is none. `first()` is `None` only for units the greeting would have refused to
    /// arm, since `claim_from` is required: then there is no list to return it to.
    /// Best-effort, diagnosed.
    fn move_back(&self, card_id: &str, list_id: Option<&str>, diag: &dyn Diag) {
        let list_id = match list_id {
            Some(list_id) => Some(Ok(list_id.to_string())),
            None => self
                .claim_from
                .first()
                .map(|name| self.board.resolve_list(&self.board_id, name)),
        };
        match list_id {
            Some(Ok(list_id)) => {
                if let Err(e) = self
                    .board
                    .move_card(card_id, &list_id, ListPosition::Bottom)
                {
                    diag.err(&e);
                }
            }
            Some(Err(e)) => diag.err(&e),
            None => {}
        }
    }

    /// Release a `trello:` key whose claim nothing recorded, by a rule that holds across a
    /// restart: prune each `[afkd-claim]` comment on the card that this account's own member
    /// posted (the author a claim's `self_author` is taken from), that does not carry this
    /// process's current owner, and that was last renewed longer ago than the claim
    /// lifetime. A claim by another member is kept. Then the card goes to the bottom of the
    /// `claim_from` list it sits in ([`sweep_source`](Self::sweep_source)'s pick), else the
    /// first.
    ///
    /// With no record, nothing says which claim was this key's, and another machine on the
    /// same account may hold a live claim on the card under an owner of its own. So only a
    /// claim nobody holds is pruned, and a fresh claim of the process before this one is
    /// left to age out. A delete that fails here is not remembered. Best-effort, as every
    /// release: a failure is diagnosed.
    fn release_unrecorded(&self, card_id: &str, diag: &dyn Diag) {
        match self
            .board
            .resolve_member(&self.board_id, &MemberRef::SelfMember)
        {
            Ok(me) => match self.board.card_comments(card_id) {
                Ok(comments) => {
                    for stale in comments.iter().filter(|c| {
                        is_claim(&c.text)
                            && c.author == me
                            && claim_owner(&c.text) != Some(self.owner.as_str())
                            && age_of(c.renewed_at) > self.claim_lifetime
                    }) {
                        if let Err(e) = self.board.delete_comment(card_id, &stale.id) {
                            diag.err(&e);
                        }
                    }
                }
                Err(e) => diag.err(&e),
            },
            Err(e) => diag.err(&e),
        }
        let source = match self.board.read_card(card_id) {
            Ok(Some(card)) => self.sweep_source(&card, &mut None),
            // Gone, archived or deleted: there is nowhere to return it to.
            Ok(None) => return,
            // A card that cannot be read goes to the first list, as one in no later list does.
            Err(e) => {
                diag.err(&e);
                Ok(None)
            }
        };
        match source {
            Ok(source) => {
                self.move_back(card_id, source.as_ref().map(|s| s.id.as_str()), diag);
            }
            Err(e) => diag.err(&e),
        }
    }

    /// Keep this card's claim comment alive for as long as afkd's fire holds it.
    /// Best-effort: a failed edit is diagnosed, and the next renewal is minutes away.
    pub(crate) fn renew(&self, unit: &Unit, renewal: u64, diag: &dyn Diag) {
        if let Err(e) = self.board.edit_comment(
            &unit.card.id,
            &unit.claim_id,
            &claim_renewal_text(&self.owner, renewal),
        ) {
            diag.err(&e);
        }
    }

    /// The unit as it crosses the wire in a `poll` reply — every field the built-in's
    /// spine read off it:
    ///
    /// - `id`: the sanitized short link (the run-name component);
    /// - `key`: the claim-journal key, `trello:<card id>` ([`Unit::key`]);
    /// - `fields`: every field of the card's `trello.Card` handle, as read once the claim
    ///   was won;
    /// - `thread`: the raw short link, stable across every claim (ADR-0067);
    /// - `seen`: the claim-read comment ids, which the brief already carries;
    /// - `self`: afkd's own member id;
    /// - `env`: the credentials and the card id the skill reads;
    /// - `files`: the brief, unframed — afkd frames `task/README.md` itself — with each link
    ///   to a file in `fetched` written as its name, and the files no text links listed at
    ///   its end ([`brief_with_files`]), and [`BRIEF_NOTE`] after that when the claim wrote
    ///   the card's files; then each of those files, which afkd copies in from where
    ///   [`fetch_files`](Self::fetch_files) wrote it; and last the card's own description
    ///   and comments, as `task/description.md` and `task/comments.json`.
    pub(crate) fn wire_unit(&self, unit: &Unit, fetched: &[FetchedFile]) -> WireUnit {
        let card_files = match (&unit.fields.description_file, &unit.fields.comments_file) {
            (Some(description), Some(comments)) => Some((description, comments)),
            _ => None,
        };
        let mut brief = brief_with_files(
            &brief_text(&unit.card, &unit.comments, &unit.self_author),
            fetched,
        );
        if card_files.is_some() {
            brief.push_str(BRIEF_NOTE);
        }
        WireUnit {
            id: sanitize(&unit.card.short_link),
            key: unit.key(),
            fields: unit.fields.clone(),
            thread: unit.card.short_link.clone(),
            seen: unit.comments.iter().map(|c| c.id.clone()).collect(),
            me: unit.self_author.clone(),
            env: BTreeMap::from([
                (ENV_API_KEY.to_string(), self.api_key.clone()),
                (ENV_TOKEN.to_string(), self.token.clone()),
                (ENV_BOARD_ID.to_string(), self.board_id.clone()),
                (ENV_CARD_ID.to_string(), unit.card.id.clone()),
            ]),
            args: Map::from_iter([("account".to_string(), self.account.clone())]),
            files: std::iter::once(WireFile::text(TASK_FILE, brief))
                .chain(fetched.iter().map(|file| {
                    WireFile::from_path(
                        format!("{TASK_DIR}/{}", file.name),
                        file.path.to_string_lossy(),
                    )
                }))
                .chain(card_files.into_iter().flat_map(|(description, comments)| {
                    [
                        WireFile::from_path(DESCRIPTION_TASK_FILE, description),
                        WireFile::from_path(COMMENTS_TASK_FILE, comments),
                    ]
                }))
                .collect(),
        }
    }

    /// The folder a claim's files are downloaded into: `<state_dir>/task-files/<key>`, the
    /// key made a plain name. `None` with no `state_dir`, and then nothing is downloaded.
    pub(crate) fn task_files_dir(&self, key: &str) -> Option<PathBuf> {
        Some(
            self.state_dir
                .as_ref()?
                .join("task-files")
                .join(sanitize(key)),
        )
    }

    /// Write the brief of `wire`, whole, as `README.md` in the claim's
    /// [`task_files_dir`](Self::task_files_dir) (no download is ever named so), and return
    /// `wire` with its `task/README.md` entry a `from` that file, for a brief over afkd's
    /// plugin line. `None`, with why said, when there is no `state_dir`, the unit has no
    /// brief text, or the file cannot be written; the caller cuts the brief instead.
    pub(crate) fn spill_brief(&self, wire: &WireUnit, diag: &dyn Diag) -> Option<WireUnit> {
        let Some(dir) = self.task_files_dir(&wire.key) else {
            diag.err(&format_args!(
                "the brief for {} is not written whole: afkd sent no state_dir",
                wire.id
            ));
            return None;
        };
        let Some(FileSource::Text(text)) = wire
            .files
            .iter()
            .find(|f| f.path == TASK_FILE)
            .map(|f| &f.source)
        else {
            return None;
        };
        let path = dir.join(BRIEF_FILE);
        if let Err(e) =
            std::fs::create_dir_all(&dir).and_then(|()| write_atomic(&path, text.as_bytes()))
        {
            diag.err(&format_args!(
                "the brief for {} is not written whole, {} cannot be written — {e}",
                wire.id,
                path.display()
            ));
            return None;
        }
        Some(with_brief_from(wire, &path.to_string_lossy()))
    }

    /// Download every file the card holds into a fresh [`task_files_dir`](Self::task_files_dir),
    /// and return what landed: the name, the url and the path of each. They are the Trello
    /// files the description and the claim-read comments link ([`files_linked_by`]), then
    /// every upload not linked yet, oldest first; a link attachment is no file, and an upload
    /// over [`MAX_ATTACHMENT_BYTES`] is said and skipped. The card's attachments are read
    /// here; a read that fails is said and leaves the text's links alone. A file that cannot
    /// be downloaded or written is said, with the card, its url and why, and left out: the
    /// brief keeps its Trello url, which the skill's `download_attachment.py` fetches. A
    /// failure never fails the claim.
    pub(crate) fn fetch_files(&self, unit: &Unit, diag: &dyn Diag) -> Vec<FetchedFile> {
        let Some(dir) = self.task_files_dir(&unit.key()) else {
            return Vec::new();
        };
        let card = named(&unit.card);
        let attachments = self
            .board
            .card_attachments(&unit.card.id)
            .unwrap_or_else(|e| {
                diag.err(&format_args!(
                    "{card}: its attachments are not read, so only the files its text links are \
                     downloaded — {e}"
                ));
                Vec::new()
            });
        let mut wanted: Vec<(String, String)> =
            files_linked_by(&unit.card.description, &unit.comments, &|url| {
                self.board.is_trello_file(url)
            });
        for attachment in attachments.iter().filter(|a| a.is_upload) {
            if !wanted.iter().any(|(_, url)| *url == attachment.url) {
                wanted.push((attachment.name.clone(), attachment.url.clone()));
            }
        }
        // The size Trello gave, which says before a download that one is over the cap.
        wanted.retain(|(_, url)| {
            let over = attachments
                .iter()
                .find(|a| a.url == *url)
                .and_then(|a| a.bytes.map(|size| (a, size)))
                .filter(|(_, size)| *size > MAX_ATTACHMENT_BYTES);
            if let Some((attachment, size)) = over {
                diag.err(&format_args!(
                    "{card}: the upload {:?} at {url} is {size} bytes, over the {} MiB the plugin \
                     downloads, and is skipped; a link to it in the brief stays a Trello link",
                    attachment.name,
                    MAX_ATTACHMENT_BYTES / (1024 * 1024)
                ));
            }
            over.is_none()
        });
        // Whatever a crashed child left under this key is not this claim's.
        self.remove_dir(&dir, diag);
        if wanted.is_empty() {
            return Vec::new();
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            diag.err(&format_args!(
                "{card}: no file it holds is downloaded, {} cannot be made — {e}",
                dir.display()
            ));
            return Vec::new();
        }
        let mut fetched: Vec<FetchedFile> = Vec::new();
        for (text, url) in wanted {
            // The two card files share the task folder, so no download is named as either.
            let names: Vec<String> = [DESCRIPTION_FILE, COMMENTS_FILE]
                .into_iter()
                .map(str::to_string)
                .chain(fetched.iter().map(|file| file.name.clone()))
                .collect();
            let name = task_file_name(&text, &url, &names);
            let path = dir.join(&name);
            let written = self
                .board
                .download_attachment(&url)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    write_atomic(&path, &bytes)
                        .map_err(|e| format!("{} cannot be written — {e}", path.display()))
                });
            match written {
                Ok(()) => fetched.push(FetchedFile { name, url, path }),
                Err(e) => diag.err(&format_args!(
                    "{card}: the file at {url} is not downloaded, and a link to it in the brief \
                     stays a Trello link for the skill's download_attachment.py — {e}"
                )),
            }
        }
        fetched
    }

    /// Delete the files downloaded for the claim `key`, with their folder. Best-effort: a
    /// folder that cannot be removed is said.
    pub(crate) fn remove_task_files(&self, key: &str, diag: &dyn Diag) {
        if let Some(dir) = self.task_files_dir(key) {
            self.remove_dir(&dir, diag);
        }
    }

    /// Remove `dir` with what it holds, and say so when it cannot be. A folder that is not
    /// there is already gone.
    fn remove_dir(&self, dir: &Path, diag: &dyn Diag) {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => diag.err(&format_args!("cannot remove {}: {e}", dir.display())),
        }
    }

    /// The clarification gate's read: a [`PARK_FILE`] marker under the attempt's scratch
    /// root means the agent asked for human input (the skill's `ask.py` wrote it), so the
    /// attempt **parks** the card. The marker is read before, and overrides, afkd's own
    /// signal-only verdict.
    pub(crate) fn classify(scratch: &Path, verdict: UnitOutcome) -> UnitOutcome {
        if scratch.join(PARK_FILE).is_file() {
            return UnitOutcome::Park;
        }
        verdict
    }

    /// A faulting attempt leaves a marked comment on the card, so the budget spent on it
    /// is legible from the board itself. afkd sends the fault's sentence; with none there
    /// is nothing to mark. A note Trello does not take is said and lost
    /// ([`post_note`](Self::post_note)).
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
        self.post_note(&unit.card, &attempt_text(n, max, reason), diag);
    }

    /// Every comment on the unit's card, for afkd's mid-run watch.
    pub(crate) fn comments(&self, unit: &Unit) -> Result<Vec<Comment>, BoardError> {
        self.board.card_comments(&unit.card.id)
    }

    /// The end of a unit's run: either the durable `[afkd-ran]` watermark (the default
    /// path) or the last-speaker backstop (the `discuss_with` path), and the lease release
    /// last of all. A park adds the [`AWAITING_LABEL`] badge first, and the [`PARK_MARKER`]
    /// naming this service after the branch and **before** the release, so the card is
    /// never badged, unclaimed and ownerless at once.
    ///
    /// No slot runs here: afkd runs `on_done`, `on_park` or `on_fail` after this returns.
    ///
    /// Returns whether the finish was delivered. Anything short of "the badge and owner
    /// marker are up, and the claim comment is gone" is remembered, and a later `release`
    /// of the key finishes it. The watermark or backstop is not part of that: one Trello
    /// does not take is said and lost ([`post_note`](Self::post_note)), and the priors a
    /// watermark supersedes are pruned only once it has landed.
    pub(crate) fn finish(
        &self,
        unit: &Unit,
        outcome: UnitOutcome,
        facts: &Facts,
        now: Instant,
        diag: &dyn Diag,
    ) -> bool {
        // The badge, owned by the kind itself, so the gate holds with an empty `on_park`.
        // It is the *finding* half, so it joins the delivery verdict.
        let mut park_owed = matches!(outcome, UnitOutcome::Park);
        if park_owed {
            match self
                .board
                .add_label(&self.board_id, &unit.card.id, AWAITING_LABEL)
            {
                Ok(()) => {
                    diag.narrate(&parked_line(&unit.card));
                    park_owed = false;
                }
                Err(e) => diag.err(&e),
            }
        }
        match &self.discuss_with {
            // Default path: post the durable high-water mark carrying `delivered_upto`
            // — the boundary fixed at the claim read — then prune the priors out of the
            // claim-read snapshot, once it has landed. Best-effort: a re-delivered comment
            // is safe.
            None => {
                let priors: Vec<String> = unit
                    .comments
                    .iter()
                    .filter(|c| is_ran(&c.text))
                    .map(|c| c.id.clone())
                    .collect();
                let text = ran_text(&self.owner, unit.delivered_upto);
                if self.post_note(&unit.card, &text, diag) {
                    prune(&*self.board, &unit.card.id, &priors, diag);
                }
            }
            // Grooming path: afkd's own last comment IS the tail boundary, so the
            // backstop guarantees afkd is the last speaker.
            Some(_) => self.post_backstop_if_silent(unit, outcome, facts, diag),
        }
        // The park owner marker: AFTER the watermark/backstop branch (posted before it,
        // it would count as afkd speaking and suppress the backstop) and BEFORE the
        // release (a badged card naming no owner is anyone's). Post new, then prune
        // priors out of the claim-read snapshot.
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
                .board
                .post_comment(&unit.card.id, &park_text(&self.service))
            {
                Ok(_) => {
                    marker_owed = false;
                    self.prune_park_priors(&unit.card.id, &mut park_priors, diag);
                }
                Err(e) => diag.err(&e),
            }
        }
        let mut release_owed = true;
        if !park_owed && !marker_owed {
            match self.board.delete_comment(&unit.card.id, &unit.claim_id) {
                Ok(()) => {
                    diag.narrate(&released_line(&unit.card));
                    release_owed = false;
                }
                Err(e) => diag.err(&e),
            }
        }
        let delivered = !release_owed;
        if delivered {
            // Nothing is left to release: the record of the claim goes with it.
            self.forget_record(&unit.card.id, diag);
        } else {
            self.remember_pending(PendingFinish {
                key: unit.key(),
                returns_to: unit.source.as_ref().map_or_else(
                    || self.claim_from.first().cloned().unwrap_or_default(),
                    |source| source.name.clone(),
                ),
                card: unit.card.clone(),
                park: park_owed,
                park_marker: marker_owed,
                park_priors,
                release: true,
                since: now,
            });
        }
        delivered
    }
}

/// Write `value` as JSON to `path`, atomically, making its folder first.
fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

/// Remove the file at `path`, and say so when it cannot be. A file that is not there is
/// already gone.
fn remove_file(path: &Path, diag: &dyn Diag) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => diag.err(&format_args!("cannot remove {}: {e}", path.display())),
    }
}

/// The dropped claim filed at `path`, or `None` when there is none to be had. A file a
/// sibling has just removed is silent. One whose read fails is said and kept for a later
/// poll. One whose bytes are no dropped claim is said and removed.
fn read_dropped(path: &Path, diag: &dyn Diag) -> Option<DroppedClaim> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            diag.err(&format_args!("cannot read {}: {e}", path.display()));
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(claim) => Some(claim),
        Err(e) => {
            diag.err(&format_args!(
                "cannot read {} as a dropped claim, so it is removed: {e}",
                path.display()
            ));
            remove_file(path, diag);
            None
        }
    }
}

/// Reduce a card id to a slug safe for a scratch dir / run token name.
pub(crate) fn sanitize(id: &str) -> String {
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
        "card".to_string()
    } else {
        slug
    }
}

// --- Pure helpers (no seam): claim/marker logic, task text, the brief.

/// The base name of an instance copy — `afkd::develop+1` is `afkd::develop` — or `None`
/// for a name that is not instance-shaped. afkd's `afkd_config::instance_base`: the
/// suffix is read off the **last** `+`, both halves must be non-empty, and the tail must
/// be all ASCII digits.
fn instance_base(name: &str) -> Option<&str> {
    let (base, digits) = name.rsplit_once('+')?;
    let shaped =
        !base.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    shaped.then_some(base)
}

/// The claim-journal key an older release kept a card's in-flight claim under (ADR-0059): the
/// card id (the move-back subject at reap), the claim comment id (the prune target) and, for
/// a card claimed from a `claim_from` list after the first, that list's id (where the reversal
/// returns it), joined by `#`. A first-list claim names no list, so its key is
/// `<card_id>#<claim_id>` whatever else `claim_from` names. This release journals
/// `trello:<card id>` and keeps the rest in a [`ClaimRecord`]; the older shape is still
/// released ([`split_card_key`]), and built here only to say so in tests.
#[cfg(test)]
fn card_key(card_id: &str, claim_id: &str, list_id: Option<&str>) -> String {
    match list_id {
        Some(list_id) => format!("{card_id}#{claim_id}#{list_id}"),
        None => format!("{card_id}#{claim_id}"),
    }
}

/// Split a [`card_key`] back into its `(card_id, claim_id, list_id)`. `None` if the key
/// carries no `#`. Splits on the first two `#` (no Trello id has one), and an empty list
/// part names no list.
fn split_card_key(key: &str) -> Option<(&str, &str, Option<&str>)> {
    let (card_id, rest) = key.split_once('#')?;
    Some(match rest.split_once('#') {
        Some((claim_id, list_id)) => (card_id, claim_id, Some(list_id).filter(|l| !l.is_empty())),
        None => (card_id, rest, None),
    })
}

/// Map a card's comments into the view the claim decision reads: the **post** time
/// orders and the **last edit** judges liveness. The whole list is handed over,
/// unfiltered, because the marker predicate lives inside the decision.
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
/// whole comment fits [`COMMENT_MAX`]: a note the board refuses as too long would mark
/// nothing at all.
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

/// Whether a later try of what failed with `e` can land: the board was not reached, or it
/// answered "too many requests" or a server error. Anything else is the board's answer
/// about the write itself, and asking again changes nothing — a `Decode` included, since
/// the board did answer, and its answer cannot be read.
fn transient(e: &BoardError) -> bool {
    match e {
        BoardError::Transport { .. } => true,
        BoardError::Status { status, .. } | BoardError::Answered { status, .. } => {
            *status == 429 || (500..=599).contains(status)
        }
        BoardError::Decode { .. }
        | BoardError::ListNotFound { .. }
        | BoardError::MemberNotFound { .. }
        | BoardError::Refused { .. }
        | BoardError::File { .. } => false,
    }
}

/// Whether `e` says that what was asked about is not there: the board answered 404.
fn is_gone(e: &BoardError) -> bool {
    matches!(e, BoardError::Status { status: 404, .. })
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

/// How a log line names a card: its title, which a person reads, and its short link, which
/// finds it.
fn named(card: &Card) -> String {
    format!("card \"{}\" ({})", card.title, card.short_link)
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

/// The line for a comment of the kind's own that Trello did not take, failing with `e`. A
/// `Decode` says the comment may have landed — the board answered, and the reply could not
/// be read — rather than that it is lost.
fn lost_line(card: &Card, text: &str, e: &BoardError) -> String {
    let (card, what) = (named(card), format!("the comment {}", quoted(text)));
    match e {
        BoardError::Decode { .. } => format!(
            "trello answered {card} with a reply the plugin could not read; {what} may or may \
             not have landed — {e}"
        ),
        _ => format!("{card}: {what} is lost — {e}"),
    }
}

/// Delete the prior watermarks a landed one supersedes. Best-effort, each failure said and
/// dropped: the newest watermark is the one a run reads, and it has landed.
fn prune(board: &dyn BoardClient, card_id: &str, priors: &[String], diag: &dyn Diag) {
    for prior in priors {
        if let Err(e) = board.delete_comment(card_id, prior) {
            diag.err(&e);
        }
    }
}

/// The success line for a won claim, naming the card's title.
fn claimed_line(card: &Card) -> String {
    format!("{ACTION_TAG} claimed card \"{}\"", card.title)
}

/// The success line for a released lease, naming the card's title.
fn released_line(card: &Card) -> String {
    format!("{ACTION_TAG} released claim on card \"{}\"", card.title)
}

/// The handover line for a parked card whose owner marker names a service this config no
/// longer runs. A handover is not a fault, so it is narrated, not diagnosed.
fn orphan_line(card: &Card, gone: &str) -> String {
    format!(
        "{ACTION_TAG} resuming card \"{}\", parked by service \"{gone}\" which this config no longer runs",
        card.title
    )
}

/// The success line for a parked card, naming the card's title and the badge a person
/// will see on the board.
fn parked_line(card: &Card) -> String {
    format!(
        "{ACTION_TAG} parked card \"{}\" awaiting a reply (label \"{AWAITING_LABEL}\")",
        card.title
    )
}

/// Build the task text: the title, or the title, a blank line, then the body.
fn task_text(card: &Card) -> String {
    if card.description.trim().is_empty() {
        card.title.clone()
    } else {
        format!("{}\n\n{}", card.title, card.description)
    }
}

/// Render the card's checklists as the brief's `## Checklists` section, or `""` when the
/// card carries none. Each checklist is a `### <name> (<done>/<total>)` header followed by
/// one `- [x] <text> · id: <id>` line per item; the `· id: <id>` is the handle the tick
/// skill needs.
fn render_checklists(card: &Card) -> String {
    if card.checklists.is_empty() {
        return String::new();
    }
    let mut s = String::from("## Checklists");
    for list in &card.checklists {
        s.push_str(&render_checklist(list));
    }
    s
}

/// One checklist rendered as its blank-line-separated header and item lines.
fn render_checklist(list: &Checklist) -> String {
    let done = list.items.iter().filter(|i| i.complete).count();
    let total = list.items.len();
    let mut s = format!("\n\n### {} ({done}/{total})", list.name);
    for item in &list.items {
        let box_glyph = if item.complete { "[x]" } else { "[ ]" };
        s.push_str(&format!("\n- {box_glyph} {} · id: {}", item.name, item.id));
    }
    s
}

/// Text of the run-end watermark comment: the marker, `owner`, and the delivery boundary
/// `upto=<epoch-seconds>` the next run measures its delta from.
fn ran_text(owner: &str, upto: SystemTime) -> String {
    let secs = upto.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{RAN_MARKER} owner={owner} upto={secs}")
}

/// The backstop comment posted at the end of a silent `discuss_with` turn. It carries no
/// marker: afkd posts it, so it is author=self, which is what both the tail boundary and
/// the brief key on.
fn backstop_text(outcome: UnitOutcome, facts: &Facts) -> String {
    match outcome {
        UnitOutcome::Clean => "reviewed, nothing to add".to_string(),
        // A parked turn that said nothing still has to leave afkd last-speaker.
        UnitOutcome::Park => "awaiting a human reply".to_string(),
        // The deciding attempt is the last failed one, so its fault reason is the
        // exhaustion reason; a `Failed` with no fault states the outcome with no reason.
        UnitOutcome::Failed => format!("run did not complete: {}", facts.fault().unwrap_or("")),
    }
}

/// Whether a comment is the run-end watermark marker.
fn is_ran(text: &str) -> bool {
    text.trim_start().starts_with(RAN_MARKER)
}

/// Text of the park owner comment: the marker and the **configured service** that parked
/// the card — never the claim owner, which changes on every restart.
fn park_text(service: &str) -> String {
    format!("{PARK_MARKER} service={service}")
}

/// Whether a comment is the park owner marker — the prefix test, so a marker whose
/// `service=` is missing or garbled is still pruned, deleted and hidden from the brief.
fn is_park(text: &str) -> bool {
    text.trim_start().starts_with(PARK_MARKER)
}

/// The service named on an `[afkd-park]` marker, if any. `None` for a non-marker, or a
/// marker carrying no (or an empty) `service=` — which reads as *no owner*.
fn park_service(text: &str) -> Option<&str> {
    let t = text.trim_start();
    if !t.starts_with(PARK_MARKER) {
        return None;
    }
    t.split_whitespace()
        .find_map(|w| w.strip_prefix("service="))
        .filter(|name| !name.is_empty())
}

/// The service named on the card's **newest** `[afkd-park]` marker, if any — newest,
/// since the prune that should leave exactly one is best-effort. Decided on
/// [`is_park`] first, so a newest marker whose value is garbled names *nobody* rather
/// than deferring to an older one.
fn park_owner(comments: &[Comment]) -> Option<&str> {
    comments
        .iter()
        .filter(|c| is_park(&c.text))
        .max_by_key(|c| c.posted_at)
        .and_then(|c| park_service(&c.text))
}

/// The delivery boundary stamped on an `[afkd-ran]` marker's text, if present and
/// parseable.
fn ran_upto(text: &str) -> Option<SystemTime> {
    let t = text.trim_start();
    if !t.starts_with(RAN_MARKER) {
        return None;
    }
    t.split_whitespace()
        .find_map(|w| w.strip_prefix("upto="))
        .and_then(|s| s.parse::<u64>().ok())
        .map(|secs| UNIX_EPOCH + Duration::from_secs(secs))
}

/// The high-water mark set by prior `[afkd-ran]` markers: the newest delivery boundary
/// they carry. A marker whose `upto=` cannot be parsed contributes nothing (ADR-0069).
fn watermark_of(comments: &[Comment]) -> Option<SystemTime> {
    comments.iter().filter_map(|c| ran_upto(&c.text)).max()
}

/// The one line between prior and new comments, for the parked sweep, the brief and the
/// delivery boundary alike: the later of the [`watermark_of`] and afkd's newest
/// **conversational** comment — control markers excluded, so this run's own claim cannot
/// mask every real human comment. On a park, that comment is the question the parking run
/// asked. `None` only when the card carries neither.
fn feedback_boundary(comments: &[Comment], self_id: &str) -> Option<SystemTime> {
    let last_word = comments
        .iter()
        .filter(|c| is_afkd(c, self_id) && !is_control_marker(&c.text))
        .map(|c| c.posted_at)
        .max();
    watermark_of(comments).max(last_word)
}

/// The delivery boundary to stamp on this run's watermark: the [`feedback_boundary`] the
/// delta was measured from or the newest delivered comment, whichever is later — anchored
/// to the board's post times, never the local clock. A run that delivered nothing never
/// moves the watermark back.
fn delivered_upto(comments: &[Comment], self_id: &str, feedback: &[Comment]) -> SystemTime {
    let prior = feedback_boundary(comments, self_id);
    let newest_delivered = feedback.iter().map(|c| c.posted_at).max();
    [prior, newest_delivered]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(UNIX_EPOCH)
}

/// Whether a comment is one of afkd's bookkeeping **control markers** (claim / attempt /
/// ran / park), dropped from the brief entirely.
pub(crate) fn is_control_marker(text: &str) -> bool {
    let t = text.trim_start();
    is_claim(text) || t.starts_with(ATTEMPT_MARKER) || t.starts_with(RAN_MARKER) || is_park(text)
}

/// Whether a comment is afkd's own: authored by afkd's member id, or — the evidence path
/// for an action carrying no `idMemberCreator` — a control marker, which nothing else
/// writes.
pub(crate) fn is_afkd(c: &Comment, self_id: &str) -> bool {
    (!self_id.is_empty() && c.author == self_id) || is_control_marker(&c.text)
}

/// The human-feedback delta to deliver this run: comments posted strictly after the
/// run's boundary, with afkd's own dropped, oldest-first.
///
/// The boundary is the [`feedback_boundary`]: the later of a prior `[afkd-ran]`
/// watermark and afkd's newest conversational comment, so on a card a develop run built
/// once a later `discuss_with` reply (that path posts no watermark) still bounds the
/// delta. With neither, all human comments are kept.
fn feedback_comments(comments: &[Comment], self_id: &str) -> Vec<Comment> {
    let boundary = feedback_boundary(comments, self_id);
    let mut kept: Vec<Comment> = comments
        .iter()
        .filter(|c| !is_afkd(c, self_id))
        .filter(|c| boundary.is_none_or(|b| c.posted_at > b))
        .cloned()
        .collect();
    kept.sort_by_key(|c| c.posted_at);
    kept
}

/// One comment rendered for the brief: `**<speaker>:** <body>`, the speaker the literal
/// `afkd` for afkd's own, else the commenter's display name.
fn render_comment(c: &Comment, self_id: &str) -> String {
    let speaker = if is_afkd(c, self_id) {
        "afkd"
    } else {
        &c.author_name
    };
    format!("**{speaker}:** {}", c.text.trim())
}

/// The brief afkd writes to `task/README.md`: the task text, the checklists, then the **full
/// comment thread** — prior conversation and the new, actionable comments, each under
/// its own heading, both oldest-first. Control markers are dropped.
fn brief_text(card: &Card, comments: &[Comment], self_id: &str) -> String {
    let mut s = task_text(card);
    let checklists = render_checklists(card);
    if !checklists.is_empty() {
        s.push_str("\n\n");
        s.push_str(&checklists);
    }
    let new = feedback_comments(comments, self_id);
    let new_ids: HashSet<&str> = new.iter().map(|c| c.id.as_str()).collect();
    let mut prior: Vec<&Comment> = comments
        .iter()
        .filter(|c| !is_control_marker(&c.text))
        .filter(|c| !new_ids.contains(c.id.as_str()))
        .collect();
    prior.sort_by_key(|c| c.posted_at);

    if !prior.is_empty() {
        s.push_str("\n\n## Earlier conversation\n");
        for c in &prior {
            s.push('\n');
            s.push_str(&render_comment(c, self_id));
            s.push('\n');
        }
    }
    if !new.is_empty() {
        s.push_str("\n\n## New comments\n");
        for c in &new {
            s.push('\n');
            s.push_str(&render_comment(c, self_id));
            s.push('\n');
        }
    }
    s
}

/// How old a card (or a claim) is right now, saturating at zero for a time in the
/// future. The one place this kind measures an age against the wall clock.
fn age_of(created_at: SystemTime) -> Duration {
    SystemTime::now()
        .duration_since(created_at)
        .unwrap_or_default()
}

/// Whether `comments` carry a still-live `[afkd-claim]` — someone's lease on this card,
/// so the scan must step over it. Measured on the **renewal**, against the wall clock,
/// with the inclusive `<= lifetime` boundary [`won_claim`] uses.
fn has_live_claim(comments: &[Comment], lifetime: Duration) -> bool {
    comments
        .iter()
        .any(|c| is_claim(&c.text) && age_of(c.renewed_at) <= lifetime)
}

/// Whether a card's `comments` pass the `discuss_with` claim gate. The boundary is
/// afkd's own last comment, with two exemptions: a `[afkd-claim]` (the lease, not
/// speech) and a `[afkd-park]` (bookkeeping posted after the turn's last word). On first
/// sight — afkd never commented — the card fires unconditionally; after that, iff a
/// comment past the boundary is from an allowed, non-self author. The whole tail is
/// scanned, so a disallowed author cannot mask an allowed one.
fn discuss_tail_passes(comments: &[Comment], gate: &DiscussGate) -> bool {
    let spoke = |c: &&Comment| c.author == gate.self_id && !is_claim(&c.text) && !is_park(&c.text);
    let Some(boundary) = comments.iter().filter(spoke).map(|c| c.posted_at).max() else {
        return true;
    };
    comments.iter().any(|c| {
        c.posted_at > boundary
            && c.author != gate.self_id
            && (gate.anyone || gate.allowed.contains(&c.author))
    })
}

#[cfg(test)]
mod tests {
    //! No network: these drive the in-memory `MockBoard` on a fake clock, ported from the
    //! built-in's own suite.
    //!
    //! What the built-in's suite drove through afkd's spine — `poll`, `run_unit`, `drive`
    //! and the journal reaper — is driven here through the calls afkd makes over the
    //! wire, in the spine's order: [`try_claim_next`](TrelloUnits::try_claim_next) for a
    //! poll; per attempt [`classify`](TrelloUnits::classify) and, on a failure,
    //! [`attempt_failed`](TrelloUnits::attempt_failed); then
    //! [`finish`](TrelloUnits::finish); and
    //! [`release_stale`](TrelloUnits::release_stale) for each key a `held` finish or a
    //! crash left behind. The slots afkd runs around them reach the board through
    //! `trello.Account` calls, which are `reads.rs`'s and `writes.rs`'s to test.
    //!
    //! Not ported, because they exercise afkd's spine rather than this vendor half: the
    //! drive loop and its attempt count, the claim journal's `claim`/`release`/`abandon`
    //! call sequences, the stop token's abandons (a settle interrupt, a stop after the
    //! win, a stop mid-scan), the panic abandon, the `service_error`/fire events, the
    //! framing of `task/README.md`, the mid-run watch and its follow-up rounds, and the
    //! cross-claim "failed twice" cap. Where one of them also asserted a board effect,
    //! that half is kept — a crash victim's reversal through `release_stale`, say.

    use super::*;
    use crate::board::{Action, MockBoard, SELF_ID};
    use crate::claim::CLAIM_MARKER;
    use crate::common::{CaptureDiag, FakeClock, TempDir, CALL_BUDGET, CLAIM_RESERVE};
    use std::sync::Arc;

    /// The built-in suite's base config. The attempt bound is afkd's, so it is not here:
    /// [`Harness::run`] takes it.
    fn cfg() -> BoardConfig {
        BoardConfig {
            board_address: "https://trello.com/b/BID/x".into(),
            board_id: "BID".into(),
            base_url: crate::client::TRELLO_BASE.into(),
            api_key: "k".into(),
            token: "t".into(),
            claim_from: vec!["Up for Grabs".into()],
            ..BoardConfig::default()
        }
    }

    /// The facts afkd sends for an attempt that proceeded.
    fn proceed() -> Facts {
        Facts::none()
    }

    /// The facts afkd sends for an attempt that faulted with `reason`.
    fn fault(reason: &str) -> Facts {
        Facts {
            signal: "fault".into(),
            reason: Some(reason.into()),
        }
    }

    /// The facts afkd sends for an attempt whose workflow broke off.
    fn broke() -> Facts {
        Facts {
            signal: "break".into(),
            ..Facts::none()
        }
    }

    /// afkd's own signal-only verdict (`UnitOutcome::from_facts`), which `classify`
    /// receives.
    fn verdict(facts: &Facts) -> UnitOutcome {
        match facts.fault() {
            Some(_) => UnitOutcome::Failed,
            None => UnitOutcome::Clean,
        }
    }

    /// The configured service every harness runs as unless a test names another.
    const TEST_SERVICE: &str = "afkd::develop";

    /// The other service on the board in the ownership tests.
    const OTHER_SERVICE: &str = "afkd::discuss";

    /// What one run of a unit came to, as afkd's spine drives it.
    struct Run {
        outcome: UnitOutcome,
        /// `finish`'s verdict: `false` is a `held` finish.
        delivered: bool,
        /// How many attempts ran.
        runs: u32,
    }

    /// The vendor half over a shared [`MockBoard`], with the fake clock and capturing
    /// diagnostic its calls are handed.
    struct Harness {
        board: Arc<MockBoard>,
        units: TrelloUnits,
        diag: CaptureDiag,
        clock: FakeClock,
    }

    impl Harness {
        /// The ordinary single-service harness: a fresh board, and an identity naming
        /// [`TEST_SERVICE`] on a roster holding only itself.
        fn new(cfg: BoardConfig, owner: &str) -> Self {
            Self::on_board(
                Arc::new(MockBoard::new()),
                cfg,
                owner,
                TEST_SERVICE,
                &[TEST_SERVICE],
            )
        }

        /// The vendor half over an **existing** board, under a named service and roster:
        /// the shape the park-ownership tests need, where two services poll one board.
        fn on_board(
            board: Arc<MockBoard>,
            cfg: BoardConfig,
            owner: &str,
            service: &str,
            roster: &[&str],
        ) -> Self {
            Self::as_service(
                board,
                cfg,
                Identity {
                    owner: owner.to_string(),
                    service: service.to_string(),
                    roster: roster.iter().map(|s| s.to_string()).collect(),
                },
            )
        }

        fn as_service(board: Arc<MockBoard>, cfg: BoardConfig, id: Identity) -> Self {
            Self::in_dir(board, cfg, id, None)
        }

        /// The same, keeping each claim's record in `state_dir` too.
        fn in_dir(
            board: Arc<MockBoard>,
            cfg: BoardConfig,
            id: Identity,
            state_dir: Option<PathBuf>,
        ) -> Self {
            let units = TrelloUnits::new(Box::new(Arc::clone(&board)), &cfg, id, state_dir);
            Self {
                board,
                units,
                diag: CaptureDiag::default(),
                clock: FakeClock::new(),
            }
        }

        /// One `poll`, raw: the board fault is the caller's.
        fn try_claim(&self) -> Result<Option<Unit>, BoardError> {
            self.units.try_claim_next(&self.diag, &self.clock)
        }

        /// One `poll` as the plugin answers it: a board fault is diagnosed and the beat
        /// idle, the built-in's swallowed poll.
        fn poll(&self) -> Option<Unit> {
            self.try_claim().unwrap_or_else(|e| {
                self.diag.err(&e);
                None
            })
        }

        /// One poll, returning the claimed card's id (if any).
        fn poll_claim(&self) -> Option<String> {
            self.poll().map(|u| u.card.id)
        }

        /// Run a claimed unit as afkd's spine does: up to `max` attempts, each scripted by
        /// `attempt` over its own fresh scratch directory; `classify` after each, and
        /// `attempt_failed` after each one that failed; then `finish` with the last
        /// attempt's outcome and facts.
        fn run(&self, unit: &Unit, max: u32, mut attempt: impl FnMut(&Path) -> Facts) -> Run {
            let (mut outcome, mut facts, mut runs) = (UnitOutcome::Failed, Facts::none(), 0);
            for n in 1..=max {
                let scratch = TempDir::new("attempt");
                facts = attempt(scratch.path());
                runs += 1;
                outcome = TrelloUnits::classify(scratch.path(), verdict(&facts));
                if outcome != UnitOutcome::Failed {
                    break;
                }
                self.units
                    .attempt_failed(unit, n, max, facts.fault(), &self.diag);
            }
            let delivered = self
                .units
                .finish(unit, outcome, &facts, self.clock.now(), &self.diag);
            Run {
                outcome,
                delivered,
                runs,
            }
        }

        /// Run `unit` through attempts whose facts are `script`, in order.
        fn run_script(&self, unit: &Unit, script: &[Facts]) -> Run {
            let mut next = script.iter().cloned();
            self.run(unit, script.len() as u32, |_| {
                next.next().unwrap_or_else(Facts::none)
            })
        }

        /// One beat as afkd's drive runs it: a poll, and the claimed unit's run through
        /// `max` attempts. The journal key a `held` finish leaves behind, if any.
        fn beat(&self, max: u32, attempt: impl FnMut(&Path) -> Facts) -> Option<String> {
            let unit = self.poll()?;
            let run = self.run(&unit, max, attempt);
            (!run.delivered).then(|| unit.key())
        }

        /// afkd's `release` of one journal key.
        fn release(&self, key: &str) -> Option<bool> {
            self.units.release_stale(key, self.clock.now(), &self.diag)
        }
    }

    /// An attempt standing in for the skill's `ask.py`: it posts the question on the card
    /// and *then* writes the [`PARK_FILE`] marker into the attempt's own scratch dir —
    /// the helper's own order — and reports `facts`.
    fn ask(board: &Arc<MockBoard>, card: &str, facts: Facts) -> impl FnMut(&Path) -> Facts {
        let (board, card) = (Arc::clone(board), card.to_string());
        move |scratch| {
            board
                .post_comment(&card, PARK_QUESTION)
                .expect("the question posts before anything parks");
            std::fs::write(scratch.join(PARK_FILE), b"").unwrap();
            facts.clone()
        }
    }

    // --- Pure helpers ---

    fn card(id: &str, title: &str, description: &str) -> Card {
        Card {
            id: id.into(),
            short_link: format!("sl-{id}"),
            title: title.into(),
            url: format!("https://trello.com/c/sl-{id}"),
            description: description.into(),
            checklists: Vec::new(),
            members: Vec::new(),
            labels: Vec::new(),
            created_at: Some(UNIX_EPOCH),
            comments: None,
            list_id: String::new(),
        }
    }

    #[test]
    fn task_text_is_title_or_title_blank_line_body() {
        assert_eq!(task_text(&card("1", "Fix", "  ")), "Fix");
        assert_eq!(task_text(&card("1", "Fix", "do x")), "Fix\n\ndo x");
    }

    #[test]
    fn sanitize_folds_unsafe_chars_and_falls_back_on_empty() {
        assert_eq!(sanitize("Card_9-x"), "Card_9-x");
        assert_eq!(sanitize("a/b c!"), "a-b-c-");
        assert_eq!(sanitize(""), "card");
    }

    /// afkd's own instance rule: the suffix is read off the last `+`, both halves must be
    /// non-empty, and the tail must be ASCII digits.
    #[test]
    fn instance_base_strips_only_an_instance_suffix() {
        assert_eq!(instance_base("afkd::develop+1"), Some("afkd::develop"));
        assert_eq!(instance_base("afkd::develop+12"), Some("afkd::develop"));
        assert_eq!(instance_base("a+b+0"), Some("a+b"));
        for name in [
            "afkd::develop",
            "worker+x",
            "worker+",
            "+0",
            "worker+1x",
            "監視+１",
        ] {
            assert_eq!(instance_base(name), None, "{name}");
        }
    }

    fn comment(id: &str, text: &str, secs: u64) -> Comment {
        Comment {
            id: id.into(),
            text: text.into(),
            // The two halves kept deliberately distinct: `author` is the member id the
            // claim/`discuss_with` paths key on, `author_name` the display name the brief
            // attributes with.
            author: "x".into(),
            author_name: "Dana Rivera".into(),
            posted_at: UNIX_EPOCH + Duration::from_secs(secs),
            renewed_at: UNIX_EPOCH + Duration::from_secs(secs),
        }
    }

    /// An `[afkd-ran]` watermark whose delivery boundary is `upto_secs` and which was
    /// itself posted at `posted_secs`.
    fn ran(id: &str, upto_secs: u64, posted_secs: u64) -> Comment {
        comment(
            id,
            &ran_text("me", UNIX_EPOCH + Duration::from_secs(upto_secs)),
            posted_secs,
        )
    }

    /// A comment afkd itself posted carrying NO marker, under a human-looking display
    /// name, so a test that passes can only have keyed on the member id.
    fn self_comment(id: &str, text: &str, secs: u64) -> Comment {
        Comment {
            author: SELF_ID.into(),
            author_name: "Robin Vale".into(),
            ..comment(id, text, secs)
        }
    }

    fn texts(comments: &[Comment]) -> Vec<&str> {
        comments.iter().map(|c| c.text.as_str()).collect()
    }

    // --- Feedback delta + brief (pure helpers, no seam) ---

    #[test]
    fn feedback_first_run_includes_all_human_comments() {
        let comments = [
            comment("h1", "please also fix the typo", 100),
            comment("h2", "and add a test", 200),
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["please also fix the typo", "and add a test"]
        );
    }

    #[test]
    fn feedback_rerun_with_no_new_comment_is_empty() {
        let comments = [comment("h1", "do the thing", 100), ran("ran1", 100, 200)];
        assert!(feedback_comments(&comments, SELF_ID).is_empty());
    }

    #[test]
    fn feedback_keeps_only_comments_after_the_watermark() {
        let comments = [
            comment("h1", "old note", 100),
            ran("ran1", 100, 200),
            comment("h2", "new note", 300),
        ];
        assert_eq!(texts(&feedback_comments(&comments, SELF_ID)), ["new note"]);
    }

    #[test]
    fn feedback_drops_afkd_own_comments() {
        // The claim/attempt/ran control markers are afkd-originated by their TEXT alone,
        // and are never echoed back into the delta, even when newer than the watermark —
        // including a claim the fire holding the card has **renewed**.
        assert!(is_control_marker(&claim_text("me")));
        assert!(is_control_marker(&claim_renewal_text("me", 132)));
        assert!(is_control_marker(&attempt_text(1, 3, "boom")));
        assert!(is_control_marker(&ran_text("me", UNIX_EPOCH)));
        assert!(is_control_marker(&park_text(TEST_SERVICE)));
        assert!(!is_control_marker("a human comment"));
        assert!(is_ran(&ran_text("me", UNIX_EPOCH)));
        assert!(!is_ran(&claim_text("me")));

        let comments = [
            ran("ran0", 50, 100),
            comment("claim1", &claim_text("me"), 200),
            comment("att1", &attempt_text(1, 3, "boom"), 300),
            comment("h1", "real feedback", 400),
            comment("claim2", &claim_renewal_text("me", 132), 500),
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["real feedback"]
        );
    }

    #[test]
    fn a_legacy_note_prefixed_comment_now_reads_as_human() {
        // The dead `[afkd-note]` prefix is inert text (ADR-0069): a comment still
        // carrying it is whoever authored it, and the brief renders the prefix verbatim.
        let card = card("1", "Fix", "do x");
        let body = "[afkd-note] here is my read:\n\n```\nboundary = max(watermark, last reply)\n```\n\n— 陳 prefers approach B 🙂  \n";
        let comments = [ran("ran0", 100, 100), comment("n1", body, 150)];
        assert_eq!(texts(&feedback_comments(&comments, SELF_ID)), [body]);

        let brief = brief_text(&card, &comments, SELF_ID);
        assert_eq!(
            brief,
            "Fix\n\ndo x\n\n## New comments\n\
             \n**Dana Rivera:** [afkd-note] here is my read:\
             \n\n```\nboundary = max(watermark, last reply)\n```\
             \n\n— 陳 prefers approach B 🙂\n"
        );
        assert!(!brief.contains("**afkd:**"), "not afkd's own: {brief:?}");
    }

    #[test]
    fn an_action_with_no_member_creator_keys_afkd_on_the_control_marker() {
        // A board action carrying no `idMemberCreator` leaves `self_author` empty, so the
        // control marker is the only thing that says "afkd wrote this".
        let claim = comment("claim1", &claim_text("me"), 100);
        let attempt = comment("att1", &attempt_text(1, 3, "boom"), 110);
        let watermark = ran("ran1", 120, 120);
        let human = comment("h1", "one more thing before you start", 300);
        for marked in [&claim, &attempt, &watermark] {
            assert_ne!(marked.author, SELF_ID, "the author is not evidence");
            assert!(is_afkd(marked, ""), "marker is the evidence: {marked:?}");
        }
        assert!(!is_afkd(&human, ""), "a human comment is not afkd's own");

        let comments = [claim, attempt, watermark, human];
        assert_eq!(
            texts(&feedback_comments(&comments, "")),
            ["one more thing before you start"]
        );
    }

    #[test]
    fn feedback_drops_an_unmarked_self_authored_comment() {
        let comments = [
            comment("h1", "two questions, then: what is the boundary?", 100),
            self_comment("self1", "q2 restated, plainly: the watermark wins", 150),
            comment("h2", "got it — go ahead", 200),
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["got it — go ahead"]
        );
        let settled = [comments[0].clone(), comments[1].clone()];
        assert!(feedback_comments(&settled, SELF_ID).is_empty());
    }

    #[test]
    fn feedback_no_watermark_boundary_ignores_this_runs_own_control_markers() {
        // With no `[afkd-ran]` the boundary is afkd's newest CONVERSATIONAL comment; this
        // run's own claim and attempt marker must not move it.
        let comments = [
            comment("h1", "grooming question", 100),
            self_comment("self1", "grooming answer", 150),
            comment("h2", "promoted, one tweak", 200),
            Comment {
                author: SELF_ID.into(),
                ..comment("claim1", &claim_text("me"), 1000)
            },
            Comment {
                author: SELF_ID.into(),
                ..comment("att1", &attempt_text(1, 3, "boom"), 1001)
            },
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["promoted, one tweak"]
        );
        let settled = [
            comments[0].clone(),
            comments[1].clone(),
            comments[3].clone(),
        ];
        assert!(feedback_comments(&settled, SELF_ID).is_empty());
    }

    #[test]
    fn feedback_uses_only_prior_ran_marker() {
        let comments = [
            ran("ran1", 100, 100),
            comment("h1", "added after the last run", 200),
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["added after the last run"]
        );
    }

    #[test]
    fn feedback_orders_comments_oldest_first_regardless_of_input_order() {
        // The real board returns comment actions newest-first.
        let comments = [
            comment("h2", "second note", 200),
            comment("h1", "first note", 100),
        ];
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["first note", "second note"]
        );
    }

    #[test]
    fn brief_no_watermark_puts_grooming_qa_in_earlier() {
        let card = card("1", "Fix", "do x");
        let comments = [
            comment("h1", "please use approach B", 100),
            self_comment("self1", "sounds good, going with B", 150),
            comment("claim1", &claim_text("me"), 180),
            comment("h2", "one more thing before you start", 200),
        ];
        let brief = brief_text(&card, &comments, SELF_ID);
        let earlier = brief
            .find("## Earlier conversation")
            .expect("prior heading");
        let new = brief.find("## New comments").expect("new heading");
        assert!(earlier < new, "earlier precedes new: {brief:?}");
        let ask_at = brief.find("please use approach B").expect("ask shown");
        let reply_at = brief
            .find("sounds good, going with B")
            .expect("reply shown");
        assert!(
            earlier < ask_at && ask_at < new && earlier < reply_at && reply_at < new,
            "grooming Q&A is earlier: {brief:?}"
        );
        let fresh_at = brief
            .find("one more thing before you start")
            .expect("post-reply human shown");
        assert!(new < fresh_at, "post-reply human is new: {brief:?}");
        assert!(!brief.contains(CLAIM_MARKER), "no claim marker: {brief:?}");
    }

    #[test]
    fn watermark_records_delivered_line_so_mid_run_comments_are_not_lost() {
        let read_set = [ran("ran0", 100, 100), comment("h1", "delivered now", 150)];
        let feedback = feedback_comments(&read_set, SELF_ID);
        let boundary = delivered_upto(&read_set, SELF_ID, &feedback);
        assert_eq!(boundary, UNIX_EPOCH + Duration::from_secs(150));

        // Run A posts its watermark at run *end* (t=400) carrying upto=150; a human
        // comment that landed mid-run at t=300 must reach the next run.
        let next_read = [
            ran("ranA", 150, 400),
            comment("h2", "added while A was running", 300),
        ];
        assert_eq!(
            texts(&feedback_comments(&next_read, SELF_ID)),
            ["added while A was running"]
        );
    }

    #[test]
    fn delivered_upto_is_never_older_than_the_boundary_the_delta_was_measured_from() {
        let at = |secs| UNIX_EPOCH + Duration::from_secs(secs);
        let cases: [(&str, Vec<Comment>, u64); 6] = [
            (
                "afkd's last word, no watermark",
                vec![
                    comment("h0", "do it over", 100),
                    self_comment("a", "redo.", 150),
                ],
                150,
            ),
            (
                "afkd's last word over upto=0",
                vec![ran("ran", 0, 120), self_comment("a", "redo.", 150)],
                150,
            ),
            (
                "a watermark newer than afkd's last word",
                vec![self_comment("a", "redo.", 150), ran("ran", 180, 190)],
                180,
            ),
            (
                "afkd's last word newer than a real watermark",
                vec![ran("ran", 250, 260), self_comment("a", "well?", 510)],
                510,
            ),
            (
                "a delivered comment newer than both",
                vec![
                    ran("ran", 100, 110),
                    self_comment("a", "redo.", 150),
                    comment("h1", "ladda upp filerna", 300),
                ],
                300,
            ),
            (
                "neither a watermark nor afkd's word",
                vec![self_comment("claim", &claim_text("me"), 90)],
                0,
            ),
        ];
        for (case, read_set, want) in cases {
            let feedback = feedback_comments(&read_set, SELF_ID);
            assert_eq!(
                delivered_upto(&read_set, SELF_ID, &feedback),
                at(want),
                "{case}"
            );
        }
    }

    #[test]
    fn an_unparseable_ran_marker_contributes_no_watermark() {
        let comments = [
            comment("h1", "old", 100),
            comment("ranX", &format!("{RAN_MARKER} owner=afkd-1 upto="), 200),
            comment("h2", "new", 300),
        ];
        assert_eq!(watermark_of(&comments), None, "no boundary to read");
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["old", "new"]
        );

        let comments = [
            comment("h1", "old", 100),
            self_comment("self1", "reply", 150),
            comment("hmid", "mid", 180),
            comment("ranY", &format!("{RAN_MARKER} owner=afkd-1"), 200),
            comment("h2", "new", 300),
        ];
        assert_eq!(watermark_of(&comments), None, "no boundary to read");
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["mid", "new"]
        );
    }

    #[test]
    fn brief_text_appends_feedback_after_description() {
        let card = card("1", "Fix", "do x");
        assert_eq!(brief_text(&card, &[], SELF_ID), task_text(&card));
        let comments = [
            comment("h1", "also handle empty input", 100),
            comment("h2", "rename the flag", 200),
        ];
        assert_eq!(
            brief_text(&card, &comments, SELF_ID),
            "Fix\n\ndo x\n\n## New comments\n\n**Dana Rivera:** also handle empty input\n\n**Dana Rivera:** rename the flag\n"
        );
    }

    #[test]
    fn brief_text_renders_checklists_section() {
        let board = MockBoard::new();
        board.add_list("src");
        board.add_card("src", "c1", "Fix", "do x");
        board.seed_checklist(
            "c1",
            "Acceptance",
            &[("i1", "done thing", true), ("i2", "todo thing", false)],
        );
        board.seed_checklist("c1", "Empty", &[]);
        let card = board
            .list_cards("src")
            .unwrap()
            .pop()
            .expect("the seeded card");

        let comments = [comment("h1", "a note", 100)];
        let brief = brief_text(&card, &comments, SELF_ID);

        let section = "## Checklists\n\n### Acceptance (1/2)\n- [x] done thing · id: i1\n- [ ] todo thing · id: i2\n\n### Empty (0/0)";
        assert!(brief.contains(section), "section shape: {brief:?}");
        let desc = brief.find("do x").expect("description shown");
        let checklists = brief.find("## Checklists").expect("checklist heading");
        let comments_at = brief.find("## New comments").expect("comments heading");
        assert!(
            desc < checklists && checklists < comments_at,
            "checklists sit between the description and the thread: {brief:?}"
        );
    }

    #[test]
    fn brief_text_without_checklists_is_unchanged() {
        let card = card("1", "Fix", "do x");
        let comments = [
            comment("h1", "also handle empty input", 100),
            comment("h2", "rename the flag", 200),
        ];
        let brief = brief_text(&card, &comments, SELF_ID);
        assert_eq!(
            brief,
            "Fix\n\ndo x\n\n## New comments\n\n**Dana Rivera:** also handle empty input\n\n**Dana Rivera:** rename the flag\n"
        );
        assert!(!brief.contains("## Checklists"), "{brief:?}");
        assert_eq!(brief_text(&card, &[], SELF_ID), task_text(&card));
    }

    #[test]
    fn brief_text_shows_prior_and_new() {
        let card = card("1", "Fix", "do x");
        let comments = [
            comment("h1", "old note", 100),
            ran("ran1", 100, 200),
            comment("h2", "new note", 300),
            self_comment("park1", &park_text("afkd::develop"), 310),
        ];
        let brief = brief_text(&card, &comments, SELF_ID);
        let earlier = brief
            .find("## Earlier conversation")
            .expect("prior heading");
        let new = brief.find("## New comments").expect("new heading");
        assert!(earlier < new, "earlier precedes new: {brief:?}");
        let old_at = brief.find("old note").expect("old note shown");
        let new_at = brief.find("new note").expect("new note shown");
        assert!(
            earlier < old_at && old_at < new,
            "old note is prior: {brief:?}"
        );
        assert!(new < new_at, "new note is under the new heading: {brief:?}");
        assert!(!brief.contains(RAN_MARKER), "no raw ran marker: {brief:?}");
        assert!(
            !brief.contains(PARK_MARKER),
            "no raw park marker: {brief:?}"
        );
    }

    #[test]
    fn brief_labels_an_unmarked_self_authored_comment_as_afkd() {
        let card = card("1", "Fix", "do x");
        let comments = [
            comment("h1", "please use approach B", 100),
            self_comment(
                "self1",
                "q2 restated, plainly:\n\n```\nboundary = max(watermark, last reply)\n```\n\n— 陳 asked the same 🙂  \n",
                150,
            ),
            comment("h2", "ship it, then", 200),
        ];
        let brief = brief_text(&card, &comments, SELF_ID);
        assert_eq!(
            brief,
            "Fix\n\ndo x\n\n## Earlier conversation\n\
             \n**Dana Rivera:** please use approach B\n\
             \n**afkd:** q2 restated, plainly:\
             \n\n```\nboundary = max(watermark, last reply)\n```\
             \n\n— 陳 asked the same 🙂\n\
             \n\n## New comments\n\
             \n**Dana Rivera:** ship it, then\n"
        );
        assert!(
            !brief.contains("Robin Vale"),
            "afkd is not named: {brief:?}"
        );
    }

    #[test]
    fn brief_drops_control_markers() {
        let card = card("1", "Fix", "do x");
        let comments = [
            comment("claim1", &claim_text("me"), 100),
            comment("att1", &attempt_text(1, 3, "boom"), 150),
            ran("ran1", 150, 200),
            comment("h1", "keep going", 300),
        ];
        let brief = brief_text(&card, &comments, SELF_ID);
        assert!(!brief.contains(CLAIM_MARKER), "no claim marker: {brief:?}");
        assert!(
            !brief.contains(ATTEMPT_MARKER),
            "no attempt marker: {brief:?}"
        );
        assert!(!brief.contains(RAN_MARKER), "no ran marker: {brief:?}");
        assert!(
            brief.contains("**Dana Rivera:** keep going"),
            "human shown: {brief:?}"
        );
    }

    #[test]
    fn new_set_stays_human_only_across_rounds() {
        let mut comments: Vec<Comment> = Vec::new();

        comments.push(comment("h1", "do the first thing", 100));
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["do the first thing"]
        );
        comments.push(self_comment("n1", "first thing done", 150));
        comments.push(ran("ran1", 150, 160));

        comments.push(comment("h2", "now the second thing", 200));
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["now the second thing"]
        );
        comments.push(self_comment("n2", "second thing done", 250));
        comments.push(ran("ran2", 250, 260));

        comments.push(comment("h3", "finally the third thing", 300));
        assert_eq!(
            texts(&feedback_comments(&comments, SELF_ID)),
            ["finally the third thing"]
        );

        let brief = brief_text(&card("1", "Fix", "do x"), &comments, SELF_ID);
        assert!(brief.contains("**afkd:** first thing done"), "{brief:?}");
        assert!(brief.contains("**afkd:** second thing done"), "{brief:?}");
        let new = brief.find("## New comments").expect("new heading");
        let third = brief.find("finally the third thing").expect("third shown");
        assert!(new < third, "the last human comment is new: {brief:?}");
        assert!(!brief.contains(RAN_MARKER), "no raw ran marker: {brief:?}");
        assert!(
            !brief.contains(CLAIM_MARKER),
            "no raw claim marker: {brief:?}"
        );
    }

    // --- Claim protocol ---

    fn seed_source_card(board: &MockBoard, id: &str) {
        board.add_list("Up for Grabs");
        board.add_list("In Progress");
        board.add_list("Review");
        board.add_card("Up for Grabs", id, "Title", "Body");
    }

    fn has_move_to(board: &MockBoard, to: &str) -> bool {
        board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::Move { list, .. } if list == to))
    }

    /// Stand in for what a slot's `trello.update_card(account, card, list=…)` does to the
    /// claimed card: leave it at the top of `list`. The slot is afkd's, and reaches the board
    /// through a `trello.Account` call (`writes.rs`), so a test that depends on where the
    /// card sits then does it itself, recorded as no request of the kind's.
    fn move_card_to(board: &MockBoard, card: &str, list: &str) {
        board.seed_card_in(card, list);
    }

    #[test]
    fn claim_wins_the_race() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed");
        assert_eq!(unit.card.id, "card1");
        assert!(!unit.claim_id.is_empty());
        // The claim is the plugin's alone: no move, no label, nothing a slot would do.
        assert!(!has_move_to(&h.board, "In Progress"));
        // The race is post → settle → re-read, on the clock it was handed.
        assert_eq!(h.clock.sleeps(), [CLAIM_SETTLE]);
    }

    // --- Dropped claims: a delete that failed is tried again ---

    /// A source card whose comments the list read nests, as Trello does, so a live claim
    /// left on it keeps a poll off; the next comment posted is dated a minute ago.
    fn seed_blockable_card(board: &MockBoard) {
        seed_source_card(board, "card1");
        board.nest_comments("card1");
        board.set_clock(live_secs(60));
    }

    /// One poll that posts a claim on `card1`, then can neither read it back nor delete it,
    /// and leaves the board answering again. The id of the claim left behind.
    fn strand_claim(h: &Harness) -> String {
        h.board.fail("read comments");
        h.board.fail("delete comment");
        assert!(h.try_claim().is_err(), "the re-read fails");
        h.board.clear_failure();
        let ids = comment_ids(&h.board, "card1");
        assert_eq!(ids.len(), 1, "the claim stays on the card");
        ids[0].clone()
    }

    fn comment_ids(board: &MockBoard, card: &str) -> Vec<String> {
        board.comments_on(card).into_iter().map(|c| c.id).collect()
    }

    /// The request to delete comment `id` of `card1`.
    fn deleting(id: &str) -> Action {
        Action::DeleteComment {
            card: "card1".into(),
            comment: id.into(),
        }
    }

    /// How many deletes the board was asked for, the failed ones included.
    fn deletes_tried(board: &MockBoard) -> usize {
        let calls = board.calls();
        calls.iter().filter(|c| **c == "delete comment").count()
    }

    /// A claim on `card1` of board `board_id`, dropped `ago` before now.
    fn dropped(board_id: &str, claim_id: &str, ago: Duration) -> DroppedClaim {
        DroppedClaim {
            board_id: board_id.into(),
            card_id: "card1".into(),
            claim_id: claim_id.into(),
            dropped_at: SystemTime::now() - ago,
        }
    }

    /// The harness of `owner`, a service on `board` keeping its state in `dir`.
    fn in_state_dir(board: &Arc<MockBoard>, owner: &str, dir: &TempDir) -> Harness {
        let id = Identity {
            owner: owner.into(),
            service: TEST_SERVICE.into(),
            roster: vec![TEST_SERVICE.into()],
        };
        Harness::in_dir(Arc::clone(board), cfg(), id, Some(dir.path().to_path_buf()))
    }

    /// The read after the claim and the delete both fail; the next poll deletes the claim
    /// and claims the card, both in that one poll.
    #[test]
    fn a_claim_whose_delete_failed_is_deleted_by_the_next_poll_which_claims_the_card() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        let stranded = strand_claim(&h);
        let before = h.board.actions().len();

        let unit = h.poll().expect("claimed in the same poll");

        assert_eq!(unit.card.id, "card1");
        assert_eq!(h.board.actions()[before], deleting(&stranded));
        assert_eq!(comment_ids(&h.board, "card1"), [unit.claim_id]);
        assert!(h.units.dropped_claims(&h.diag).is_empty());
    }

    /// A lost race whose delete fails: the next poll deletes our comment, by its id, and
    /// leaves the winner's, which keeps holding the card.
    #[test]
    fn a_lost_claim_whose_delete_failed_is_deleted_and_the_winners_stays() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(live_secs(60));
        h.board
            .seed_comment("card1", "winner", &claim_text("rival"), live_secs(120));
        h.board.fail("delete comment");
        assert!(h.poll().is_none(), "the race is lost");
        let ours = comment_ids(&h.board, "card1")[1].clone();
        h.board.clear_failure();
        h.board.nest_comments("card1");
        let before = h.board.actions().len();

        assert!(h.poll().is_none(), "the winner holds the card");

        assert_eq!(h.board.actions()[before..], [deleting(&ours)]);
        assert_eq!(comment_ids(&h.board, "card1"), ["winner"]);
    }

    /// A claim remembered in the state directory is deleted by the process that comes after,
    /// under another owner, and its file goes with it.
    #[test]
    fn a_dropped_claim_is_deleted_after_a_restart() {
        let dir = TempDir::new("dropped-restart");
        let board = Arc::new(MockBoard::new());
        seed_blockable_card(&board);
        let stranded = strand_claim(&in_state_dir(&board, "afkd-1", &dir));
        let file = dir.path().join(format!("dropped-claims/{stranded}.json"));
        assert!(file.is_file(), "remembered in {}", file.display());

        let second = in_state_dir(&board, "afkd-2", &dir);
        let before = board.actions().len();
        let unit = second.poll().expect("claimed");

        assert_eq!(board.actions()[before], deleting(&stranded));
        assert_eq!(comment_ids(&board, "card1"), [unit.claim_id]);
        assert!(!file.exists(), "forgotten once deleted");
    }

    /// A claim the board no longer has when it is tried again is forgotten, with nothing
    /// said, and no later poll asks for it.
    #[test]
    fn a_dropped_claim_that_is_already_gone_is_forgotten() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        let stranded = strand_claim(&h);
        h.board
            .delete_comment("card1", &stranded)
            .expect("a person removes it");
        let said = h.diag.errs().len();

        assert!(h.poll().is_some());
        let tried = deletes_tried(&h.board);
        assert!(h.poll().is_none(), "our own claim holds the card");

        assert_eq!(h.diag.errs().len(), said, "a 404 is no problem");
        assert_eq!(deletes_tried(&h.board), tried);
        assert!(h.units.dropped_claims(&h.diag).is_empty());
    }

    /// Another service claims the card between the failed delete and the next poll: only the
    /// remembered claim is deleted, and the new one stays.
    #[test]
    fn a_retried_delete_leaves_a_claim_posted_since() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        let stranded = strand_claim(&h);
        h.board.seed_comment_by(
            "card1",
            "theirs",
            &claim_text("afkd-9"),
            "mem-rival",
            live_secs(10),
        );
        let before = h.board.actions().len();

        assert!(h.poll().is_none(), "their claim holds the card");

        assert_eq!(h.board.actions()[before..], [deleting(&stranded)]);
        assert_eq!(comment_ids(&h.board, "card1"), ["theirs"]);
    }

    /// A claim dropped longer ago than the claim lifetime holds nothing by now: it is
    /// forgotten, and the board is not asked.
    #[test]
    fn a_dropped_claim_past_its_lifetime_is_forgotten_with_no_request() {
        let dir = TempDir::new("dropped-expired");
        let board = Arc::new(MockBoard::new());
        board.add_list("Up for Grabs");
        let h = in_state_dir(&board, "me", &dir);
        let old = CLAIM_LIFETIME + Duration::from_secs(1);
        h.units
            .remember_dropped(dropped("BID", "old", old), &h.diag);

        assert!(h.poll().is_none());

        assert_eq!(deletes_tried(&board), 0);
        assert!(!dir.path().join("dropped-claims/old.json").exists());
    }

    /// A state directory is shared by every service: one on another board neither tries the
    /// claim, where a 404 would forget it wrongly, nor removes its file.
    #[test]
    fn a_dropped_claim_of_another_board_is_left_in_its_file() {
        let dir = TempDir::new("dropped-other-board");
        let board = Arc::new(MockBoard::new());
        board.add_list("Up for Grabs");
        let h = in_state_dir(&board, "me", &dir);
        h.units
            .remember_dropped(dropped("OTHER", "theirs", Duration::ZERO), &h.diag);

        assert!(h.poll().is_none());

        assert_eq!(deletes_tried(&board), 0);
        assert!(dir.path().join("dropped-claims/theirs.json").is_file());
    }

    /// A board that does not answer a retried delete ends the round at once, keeping every
    /// claim, and the poll goes on to its scan.
    #[test]
    fn a_board_that_does_not_answer_ends_the_round_of_deletes_and_not_the_poll() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        for id in ["one", "two"] {
            h.units
                .remember_dropped(dropped("BID", id, Duration::ZERO), &h.diag);
        }
        h.board.fail("delete comment");

        assert!(h.try_claim().expect("the poll goes on").is_none());

        assert_eq!(h.board.calls()[..2], ["delete comment", "board cards"]);
        assert_eq!(deletes_tried(&h.board), 1);
        assert_eq!(h.units.dropped_claims(&h.diag).len(), 2);
    }

    /// A delete the board answers with a failure keeps the claim and tries the next.
    #[test]
    fn a_refused_retry_keeps_the_claim_and_tries_the_next() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        for id in ["one", "two"] {
            h.units
                .remember_dropped(dropped("BID", id, Duration::ZERO), &h.diag);
        }
        h.board.fail_status("delete comment", 403);

        assert!(h.try_claim().expect("the poll goes on").is_none());

        assert_eq!(deletes_tried(&h.board), 2);
        assert_eq!(h.units.dropped_claims(&h.diag).len(), 2);
    }

    /// A claim given back after the win, and whose delete fails, is deleted by the next
    /// poll.
    #[test]
    fn a_failed_delete_of_a_given_back_claim_is_tried_again() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        h.board.fail("read card fields");
        h.board.fail("delete comment");
        assert!(h.try_claim().is_err());
        h.board.clear_failure();
        let stranded = comment_ids(&h.board, "card1")[0].clone();
        let before = h.board.actions().len();

        let unit = h.poll().expect("claimed");

        assert_eq!(h.board.actions()[before], deleting(&stranded));
        assert_eq!(comment_ids(&h.board, "card1"), [unit.claim_id]);
    }

    /// The claim of a unit handed back unrun, whose delete fails, is deleted by the next poll.
    #[test]
    fn a_failed_delete_of_a_handed_back_claim_is_tried_again() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        let first = h.poll().expect("claimed");
        h.board.fail("delete comment");
        h.units.hand_back(&first, &h.diag);
        h.board.clear_failure();
        let before = h.board.actions().len();

        let second = h.poll().expect("claimed again");

        assert_eq!(h.board.actions()[before], deleting(&first.claim_id));
        assert_eq!(comment_ids(&h.board, "card1"), [second.claim_id]);
    }

    /// A released claim whose delete fails is deleted by the next poll.
    #[test]
    fn a_failed_delete_of_a_released_claim_is_tried_again() {
        let h = Harness::new(cfg(), "me");
        seed_blockable_card(&h.board);
        let first = h.poll().expect("claimed");
        h.board.fail("delete comment");
        assert_eq!(h.release(&first.key()), Some(true));
        h.board.clear_failure();
        let before = h.board.actions().len();

        let second = h.poll().expect("claimed again");

        assert_eq!(h.board.actions()[before], deleting(&first.claim_id));
        assert_eq!(comment_ids(&h.board, "card1"), [second.claim_id]);
    }

    /// With a state directory that cannot be written, a dropped claim is said and kept in
    /// memory, and the next poll still deletes it.
    #[test]
    fn a_dropped_claim_that_cannot_be_written_stays_in_memory() {
        let dir = TempDir::new("dropped-unwritable");
        std::fs::write(dir.path().join("dropped-claims"), b"").unwrap();
        let board = Arc::new(MockBoard::new());
        seed_blockable_card(&board);
        let h = in_state_dir(&board, "me", &dir);
        let stranded = strand_claim(&h);
        assert!(h
            .diag
            .errs()
            .iter()
            .any(|e| e.starts_with("cannot remember the claim on card card1 in ")));
        let before = board.actions().len();

        assert!(h.poll().is_some());

        assert_eq!(board.actions()[before], deleting(&stranded));
    }

    /// A file in the folder that is no dropped claim is said once and removed.
    #[test]
    fn a_garbled_dropped_claim_is_removed() {
        let dir = TempDir::new("dropped-garbled");
        let file = dir.path().join("dropped-claims/garbled.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"{").unwrap();
        let board = Arc::new(MockBoard::new());
        board.add_list("Up for Grabs");
        let h = in_state_dir(&board, "me", &dir);

        assert!(h.poll().is_none());
        assert!(h.poll().is_none());

        assert!(!file.exists());
        let errs = h.diag.errs();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("as a dropped claim, so it is removed"),
            "{errs:?}"
        );
        assert_eq!(deletes_tried(&board), 0);
    }

    /// A file in the folder that cannot be read is said and left for a later poll.
    #[test]
    fn a_dropped_claim_that_cannot_be_read_is_kept() {
        let dir = TempDir::new("dropped-unread");
        // A directory in the place of the file, so that reading it fails.
        let entry = dir.path().join("dropped-claims/unread.json");
        std::fs::create_dir_all(&entry).unwrap();
        let board = Arc::new(MockBoard::new());
        board.add_list("Up for Grabs");
        let h = in_state_dir(&board, "me", &dir);

        assert!(h.poll().is_none());

        assert!(entry.exists());
        let errs = h.diag.errs();
        assert_eq!(errs.len(), 1, "{errs:?}");
        let said = format!("cannot read {}: ", entry.display());
        assert!(errs[0].starts_with(&said), "{errs:?}");
        assert_eq!(deletes_tried(&board), 0);
    }

    // --- The `only_members` intake gate ---

    fn gated_cfg(who: MemberRef) -> BoardConfig {
        BoardConfig {
            only_members: Some(vec![who]),
            ..cfg()
        }
    }

    /// A source list whose head card carries no member and whose second card is
    /// `SELF_ID`'s — the head-of-line-blocking shape the gate has to scan past.
    fn seed_two_cards_second_is_ours(board: &MockBoard) {
        seed_source_card(board, "card1");
        board.add_card("Up for Grabs", "card2", "Second", "Body");
        board.seed_card_member("card2", SELF_ID);
    }

    #[test]
    fn only_members_skips_ineligible_head_and_claims_the_next() {
        let h = Harness::new(gated_cfg(MemberRef::SelfMember), "me");
        seed_two_cards_second_is_ours(&h.board);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        // The gate runs strictly before the claim is posted.
        assert!(h.board.comments_on("card1").is_empty());
    }

    #[test]
    fn only_members_with_no_eligible_card_claims_nothing() {
        let h = Harness::new(gated_cfg(MemberRef::SelfMember), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.set_clock(1000);

        let claimed = h
            .try_claim()
            .expect("an empty eligible set is not an error");
        assert!(claimed.is_none());
        assert!(h.board.comments_on("card1").is_empty());
        assert!(h.board.comments_on("card2").is_empty());
    }

    #[test]
    fn without_only_members_the_head_card_is_claimed_and_no_member_resolved() {
        let h = Harness::new(cfg(), "me");
        seed_two_cards_second_is_ours(&h.board);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
        assert_eq!(h.board.resolve_count(), 0);
    }

    #[test]
    fn only_members_resolves_once_per_poll() {
        let h = Harness::new(gated_cfg(MemberRef::SelfMember), "me");
        seed_two_cards_second_is_ours(&h.board);
        h.board.set_clock(1000);
        for _ in 0..3 {
            let _ = h.poll();
        }
        assert_eq!(h.board.resolve_count(), 3);
    }

    /// Each member is resolved once a poll, across every list the poll reads: two members
    /// over two lists cost two resolves a poll, not one per card or per list.
    #[test]
    fn only_members_resolves_each_member_once_per_poll_across_lists() {
        let h = Harness::new(
            BoardConfig {
                only_members: Some(vec![
                    MemberRef::SelfMember,
                    MemberRef::Username("marisa".into()),
                ]),
                ..two_lists_cfg()
            },
            "me",
        );
        seed_two_lists(&h.board);
        h.board.seed_board_member("marisa", "marisa-id");
        h.board.add_card("Ideas 💡", "idea1", "First", "Body");
        h.board.add_card("Ideas 💡", "idea2", "Second", "Body");
        h.board.set_clock(1000);
        for _ in 0..3 {
            let _ = h.poll();
        }
        assert_eq!(h.board.resolve_count(), 6);
    }

    /// Any one of the members on the card is enough: a card carrying only the second of two
    /// is claimed, and one carrying neither is stepped over, unposted.
    #[test]
    fn only_members_lets_a_card_through_when_either_member_is_on_it() {
        let h = Harness::new(
            BoardConfig {
                only_members: Some(vec![
                    MemberRef::SelfMember,
                    MemberRef::Username("marisa".into()),
                ]),
                ..cfg()
            },
            "me",
        );
        h.board.seed_board_member("marisa", "marisa-id");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.seed_card_member("card2", "marisa-id");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        assert!(h.board.comments_on("card1").is_empty());
    }

    #[test]
    fn only_members_unknown_username_is_logged_and_claims_nothing() {
        let h = Harness::new(gated_cfg(MemberRef::Username("ghost".into())), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        assert!(h.poll().is_none());
        assert!(h.poll().is_none());
        assert_eq!(
            h.diag.errs(),
            ["trello resolve member: no member named 'ghost'"; 2]
        );
        assert!(h.board.comments_on("card1").is_empty());
    }

    // --- Several `claim_from` lists ---

    /// A `claim_from` naming two lists: `Ideas 💡` first, then the suite's `Up for Grabs`.
    fn two_lists_cfg() -> BoardConfig {
        BoardConfig {
            claim_from: vec!["Ideas 💡".into(), "Up for Grabs".into()],
            ..cfg()
        }
    }

    /// `card1` in `Up for Grabs`, the second list, and an empty `Ideas 💡` beside it.
    fn seed_two_lists(board: &MockBoard) {
        seed_source_card(board, "card1");
        board.add_list("Ideas 💡");
    }

    /// The lists are read in the order written, each from the top, and a gate means the
    /// same in each: the first list's assigned card wins over the second's, past the
    /// unassigned card at its head; and once the first holds only that card, the second's
    /// assigned card is claimed rather than held up behind it.
    #[test]
    fn claim_from_scans_its_lists_in_order_with_the_gates_in_each() {
        let h = Harness::new(
            BoardConfig {
                only_members: Some(vec![MemberRef::SelfMember]),
                ..two_lists_cfg()
            },
            "me",
        );
        seed_two_lists(&h.board);
        h.board.add_card(
            "Ideas 💡",
            "idea1",
            "Ingen tilldelad ännu: ett långt kortnamn som ingen har tagit 🎬",
            "",
        );
        h.board
            .add_card("Ideas 💡", "idea2", "Vår: städschema för kontoret", "Body");
        h.board.seed_card_member("idea2", SELF_ID);
        h.board.seed_card_member("card1", SELF_ID);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("idea2"), "A before B");
        move_card_to(&h.board, "idea2", "In Progress");
        assert_eq!(
            h.poll_claim().as_deref(),
            Some("card1"),
            "B when A holds no eligible card"
        );
        assert_eq!(h.poll_claim(), None);
        assert!(h.board.comments_on("idea1").is_empty());
        // The member resolves once a poll, however many lists the poll reads.
        assert_eq!(h.board.resolve_count(), 3);
    }

    /// The source list rides in the claim's record, so a card the plugin puts back goes to
    /// the list it was claimed from: a second-list card's record names that list, and its
    /// reversal moves it there with no resolve; a first-list card's record names none, and
    /// its reversal resolves the first name. The key is the card's either way.
    #[test]
    fn a_card_claimed_from_a_later_list_is_put_back_in_that_list() {
        let h = Harness::new(two_lists_cfg(), "me");
        seed_two_lists(&h.board);
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed from the second list");
        move_card_to(&h.board, "card1", "In Progress");
        let key = h.units.wire_unit(&unit, &[]).key;
        assert_eq!(key, "trello:card1");
        assert_eq!(
            lock(&h.units.records)["card1"],
            ClaimRecord {
                card_id: "card1".into(),
                claim_id: "c1000".into(),
                list_id: Some("Up for Grabs".into()),
            }
        );
        let before = (h.board.actions().len(), h.board.calls().len());
        assert_eq!(h.release(&key), Some(true));
        assert_eq!(h.board.calls()[before.1..], ["delete comment", "move card"]);
        assert_eq!(
            h.board.actions()[before.0..],
            [
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "c1000".into(),
                },
                Action::Move {
                    card: "card1".into(),
                    list: "Up for Grabs".into(),
                    position: ListPosition::Bottom,
                },
            ],
        );

        assert!(
            lock(&h.units.records).is_empty(),
            "the record goes with the release"
        );

        // A first-list card's record names no list, and it goes back to the first list.
        h.board.add_card("Ideas 💡", "idea1", "Förslag 💡", "Body");
        h.board.set_clock(2000);
        let unit = h.poll().expect("claimed from the first list");
        let key = h.units.wire_unit(&unit, &[]).key;
        assert_eq!(key, "trello:idea1");
        assert_eq!(lock(&h.units.records)["idea1"].list_id, None);
        assert_eq!(h.release(&key), Some(true));
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "idea1".into(),
                list: "Ideas 💡".into(),
                position: ListPosition::Bottom,
            }),
        );
    }

    /// An owed finish given up on returns the card to the list it was claimed from, and
    /// the give-up line names that list.
    #[test]
    fn a_given_up_finish_returns_a_later_list_card_to_its_own_list() {
        let h = Harness::new(two_lists_cfg(), "me");
        seed_two_lists(&h.board);
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h.beat(1, |_| fault("boom")).expect("held");
        assert_eq!(held, "trello:card1");
        assert_eq!(
            lock(&h.units.records)["card1"].list_id.as_deref(),
            Some("Up for Grabs"),
            "a held finish keeps its record"
        );

        h.board.fail_status("delete comment", 403);
        h.clock.advance(Duration::from_secs(60));
        assert_eq!(h.release(&held), Some(true));
        assert!(h.diag.errs().contains(
            &"giving up on the finish for card \"Title\" (card1) after 1m: the claim release \
              still owed — trello delete comment: board returned status 403; returning it to \
              \"Up for Grabs\""
                .to_string()
        ));
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "card1".into(),
                list: "Up for Grabs".into(),
                position: ListPosition::Bottom,
            }),
        );
    }

    /// `id` badged in `list`, holding afkd's question, then `marker` (when given) and a
    /// human's reply after it: a parked card the sweep may claim.
    fn seed_answered_park(board: &MockBoard, list: &str, id: &str, marker: Option<&str>) {
        board.add_card(list, id, "Odlingsråd: så en rad — 修复 🚨", "Body");
        board.seed_card_label(id, AWAITING_LABEL);
        board.seed_comment_by(id, &format!("ask-{id}"), PARK_QUESTION, SELF_ID, 200);
        if let Some(marker) = marker {
            board.seed_comment_by(id, &format!("park-{id}"), marker, SELF_ID, 210);
        }
        board.seed_comment_named(
            id,
            &format!("reply-{id}"),
            PARK_REPLY,
            "mem-otto",
            "Otto Ek",
            300,
        );
    }

    /// A card parked in the second list, where it was claimed and discussed — no
    /// `on_claim` moves it — and then answered, is claimed by the sweep under that list:
    /// a crash's reversal and a given-up finish both put it back there.
    #[test]
    fn the_sweep_claims_a_second_list_card_under_its_list() {
        // Each leg parks `card1` from `Up for Grabs`, answers it, and claims it again.
        let swept = || {
            let h = Harness::new(two_lists_cfg(), "me");
            seed_two_lists(&h.board);
            h.board.set_clock(1000);
            assert_eq!(h.beat(2, ask(&h.board, "card1", fault("parked"))), None);
            assert!(is_badged(&h.board, "card1"));
            h.board
                .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
            h.board.set_clock(3000);
            let unit = h.poll().expect("the sweep claims the answered card");
            assert!(!is_badged(&h.board, "card1"));
            assert_eq!(unit.key(), "trello:card1");
            assert_eq!(unit.record().list_id.as_deref(), Some("Up for Grabs"));
            (h, unit)
        };

        // A crash: the reversal moves it to the bottom of its own list.
        let (h, unit) = swept();
        assert_eq!(h.release(&unit.key()), Some(true));
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "card1".into(),
                list: "Up for Grabs".into(),
                position: ListPosition::Bottom,
            }),
        );

        // A park finish whose claim release the board will not take, given up on.
        let (h, unit) = swept();
        h.board.fail("delete comment");
        let run = h.run(&unit, 1, ask(&h.board, "card1", fault("parked")));
        assert!(!run.delivered, "held");
        h.board.fail_status("delete comment", 403);
        h.clock.advance(Duration::from_secs(60));
        assert_eq!(h.release(&unit.key()), Some(true));
        assert!(
            h.diag
                .errs()
                .iter()
                .any(|e| e.ends_with("returning it to \"Up for Grabs\"")),
            "{:?}",
            h.diag.errs()
        );
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "card1".into(),
                list: "Up for Grabs".into(),
                position: ListPosition::Bottom,
            }),
        );
    }

    /// A swept card in the first list, or in no `claim_from` list at all, records no list,
    /// and its reversal returns it to the first list.
    #[test]
    fn the_sweep_records_no_list_for_a_first_list_or_outside_card() {
        for list in ["Ideas 💡", "In Progress"] {
            let h = Harness::new(two_lists_cfg(), "me");
            seed_two_lists(&h.board);
            seed_answered_park(&h.board, list, "p0", None);
            h.board.set_clock(1000);

            let unit = h.poll().expect("the sweep claims the answered card");
            assert_eq!(unit.card.id, "p0", "{list}");
            assert_eq!(unit.key(), "trello:p0", "{list}");
            assert_eq!(unit.record().list_id, None, "{list}");
            assert_eq!(h.release(&unit.key()), Some(true));
            assert_eq!(
                h.board.actions().last(),
                Some(&Action::Move {
                    card: "p0".into(),
                    list: "Ideas 💡".into(),
                    position: ListPosition::Bottom,
                }),
                "{list}"
            );
        }
    }

    /// The sweep's lists resolve before it narrates a takeover or posts a claim, so a
    /// resolve that fails leaves an orphaned card exactly as it found it.
    #[test]
    fn a_sweep_resolve_failure_posts_nothing_and_narrates_no_takeover() {
        let h = Harness::new(two_lists_cfg(), "me");
        seed_two_lists(&h.board);
        seed_answered_park(
            &h.board,
            "Up for Grabs",
            "p0",
            Some(&park_text("afkd::gone")),
        );
        h.board.set_clock(1000);
        h.board.fail("resolve list");

        assert!(h.try_claim().is_err(), "the poll fails");
        assert!(!h.board.calls().contains(&"post comment"));
        assert_eq!(h.board.comments_on("p0").len(), 3, "nothing posted");
        assert!(h.board.actions().is_empty(), "{:?}", h.board.actions());
        assert!(is_badged(&h.board, "p0"));
        assert!(
            h.diag.narrated().is_empty(),
            "no takeover narrated: {:?}",
            h.diag.narrated()
        );

        // With the board back, the same beat takes it over under its list.
        h.board.clear_failure();
        let unit = h.poll().expect("taken over");
        assert_eq!(unit.key(), "trello:p0");
        assert_eq!(unit.record().list_id.as_deref(), Some("Up for Grabs"));
        assert!(h
            .diag
            .narrated()
            .iter()
            .any(|l| l.contains("which this config no longer runs")));
    }

    /// Every name resolves before any list is read, so a name the board lacks fails the
    /// poll naming it, even while an earlier list holds a claimable card.
    #[test]
    fn claim_from_names_a_list_the_board_lacks_and_the_poll_fails_naming_it() {
        let h = Harness::new(
            BoardConfig {
                claim_from: vec!["Up for Grabs".into(), "Nirgendwo 🚫".into()],
                ..cfg()
            },
            "me",
        );
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        let e = h.try_claim().err().expect("the poll fails");
        assert_eq!(
            e.to_string(),
            "trello resolve list: no list named 'Nirgendwo 🚫'"
        );
        assert!(!h.board.calls().contains(&"list cards"));
        assert!(h.board.comments_on("card1").is_empty());
    }

    // --- The journal key, its record and `release` (ADR-0059) ---

    /// The older release's `card#claim[#list]` key still splits, as the release of a key an
    /// older release journaled reads it.
    #[test]
    fn card_key_round_trips_through_split() {
        assert_eq!(card_key("card1", "claim1", None), "card1#claim1");
        assert_eq!(
            split_card_key("card1#claim1"),
            Some(("card1", "claim1", None))
        );
        assert_eq!(split_card_key("garbage"), None);
        // A later list's id rides as a third part.
        let key = card_key("card1", "claim1", Some("5f2a9c0e1b"));
        assert_eq!(key, "card1#claim1#5f2a9c0e1b");
        assert_eq!(
            split_card_key(&key),
            Some(("card1", "claim1", Some("5f2a9c0e1b")))
        );
        assert_eq!(
            split_card_key("card1#claim1#"),
            Some(("card1", "claim1", None))
        );
    }

    /// The key afkd journals is `trello:<card id>`, the card's own, and the claim comment
    /// the reaper needs is the plugin's record; a clean finish is delivered — so afkd
    /// releases the entry rather than holding it — and takes the record with it.
    #[test]
    fn a_won_claim_is_keyed_by_its_card_and_a_clean_finish_delivers() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let unit = h.poll().expect("claimed");
        assert_eq!(h.units.wire_unit(&unit, &[]).key, "trello:card1");
        assert_eq!(
            h.units.record_of("card1", &h.diag),
            Some(ClaimRecord {
                card_id: "card1".into(),
                claim_id: "c1000".into(),
                list_id: None,
            })
        );
        assert!(h.run_script(&unit, &[proceed()]).delivered);
        assert_eq!(h.units.record_of("card1", &h.diag), None);
    }

    /// The unit hands over every field of the card's handle as the board has the card once
    /// the claim is won, the same the claim's own read gives: the list it is in, the board's
    /// short link, the number, and the claim comment the card now carries beside them.
    #[test]
    fn a_claimed_card_carries_every_handle_field() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_card_label("card1", "afkd/ready");
        h.board.seed_board_member("otto", "mem-otto");
        h.board.seed_card_member("card1", "mem-otto");
        h.board.set_clock(1000);
        let unit = h.poll().expect("claimed");
        assert_eq!(
            h.board.calls().last(),
            Some(&"read card fields"),
            "the handle is the claim's last read"
        );
        let fields = h.board.card_handle("card1").unwrap();
        assert_eq!(unit.fields, fields);
        assert_eq!(h.units.wire_unit(&unit, &[]).fields, fields);
        assert_eq!(
            (
                fields.name.as_str(),
                fields.list.as_str(),
                fields.board.as_str()
            ),
            ("Title", "Up for Grabs", "mockboard")
        );
        assert_eq!(fields.labels, ["afkd/ready"]);
        assert_eq!(fields.members, ["otto"]);
    }

    /// The unit carries the account the settings name — key, token and base URL — as
    /// `args.account`, the one value every slot is passed beside the run and the card.
    #[test]
    fn wire_unit_args_carry_the_account_from_the_settings() {
        let h = Harness::new(
            BoardConfig {
                api_key: "KEY".into(),
                token: "TOKEN".into(),
                base_url: "http://127.0.0.1:9/1".into(),
                ..cfg()
            },
            "me",
        );
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let unit = h.poll().expect("claimed");

        let wire = h.units.wire_unit(&unit, &[]);
        assert_eq!(
            serde_json::Value::Object(wire.args),
            serde_json::json!({"account": {
                "api_key": "KEY",
                "token": "TOKEN",
                "base_url": "http://127.0.0.1:9/1",
            }})
        );
    }

    /// A claim won on a card whose handle cannot be read is not kept: the claim comment is
    /// deleted, the error propagates as a failed re-read does, no record is left, and a
    /// parked card is badged again, since the badge is what the next sweep finds it by.
    #[test]
    fn a_claim_whose_handle_cannot_be_read_is_dropped() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("read card fields");
        let e = h.try_claim().err().expect("the poll fails");
        assert_eq!(
            e.to_string(),
            "trello read card fields: no response (mock failure)"
        );
        assert!(h.board.comments_on("card1").is_empty(), "the claim is gone");
        assert!(lock(&h.units.records).is_empty());
        assert!(h.diag.narrated().is_empty(), "nothing was claimed");

        // A parked card the sweep claims loses its badge to the claim, and gets it back.
        let parked = Harness::new(two_lists_cfg(), "me");
        seed_two_lists(&parked.board);
        seed_answered_park(&parked.board, "Ideas 💡", "p0", None);
        parked.board.set_clock(1000);
        parked.board.fail("read card fields");
        assert!(parked.try_claim().is_err());
        assert!(is_badged(&parked.board, "p0"), "badged again");
        assert!(!parked
            .board
            .comments_on("p0")
            .iter()
            .any(|c| is_claim(&c.text)));
        parked.board.clear_failure();
        assert!(parked.poll().is_some(), "the next beat claims it");
    }

    /// A claim writes the card's description byte for byte and the comments it read, oldest
    /// first, to `<state_dir>/cards/<card id>/`, names both in the handle, hands both to
    /// the run after the brief, and the brief ends by saying so.
    #[test]
    fn a_claim_writes_the_cards_description_and_comments_whole() {
        let dir = TempDir::new("card-files-claim");
        let description = "## Spec 修复\r\n\r\n```\nx\n```\n\n\n";
        let h = files_harness(&dir, description);
        h.board
            .seed_comment_by("card1", "h2", "second 🚨", "bob", 200);
        h.board
            .seed_comment_by("card1", "h1", "first", "alice", 100);

        let unit = h.poll().expect("claimed");
        let folder = dir.path().join("cards/card1");
        assert_eq!(
            unit.fields.description_file.as_deref(),
            folder.join("description.md").to_str()
        );
        assert_eq!(
            unit.fields.comments_file.as_deref(),
            folder.join("comments.json").to_str()
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("description.md")).unwrap(),
            description
        );
        let written: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(folder.join("comments.json")).unwrap()).unwrap();
        let bodies: Vec<(&str, &str)> = written
            .iter()
            .map(|c| (c["id"].as_str().unwrap(), c["body"].as_str().unwrap()))
            .collect();
        assert_eq!(bodies[..2], [("h1", "first"), ("h2", "second 🚨")]);
        assert!(
            written
                .iter()
                .any(|c| c["body"].as_str().is_some_and(is_claim)),
            "the claim comment the read held is in it too"
        );

        let wire = h.units.wire_unit(&unit, &[]);
        let [description_entry, comments_entry] = card_file_entries(&dir);
        assert_eq!(wire.files.len(), 3);
        assert_eq!(wire.files[1..], [description_entry, comments_entry]);
        assert!(text_of(&wire.files[0]).ends_with(BRIEF_NOTE));
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    /// Trello gives a page of at most 1000 comments, but a claim's `comments.json` holds
    /// every comment the card has: the claim judges its lock off the newest window and then
    /// reads on to the oldest for the file.
    #[test]
    fn a_claim_on_a_card_with_over_a_thousand_comments_writes_them_all() {
        let dir = TempDir::new("card-files-long-thread");
        let h = files_harness(&dir, "long thread");
        h.board.window_comments(1000);
        for n in 1..=1200_u64 {
            h.board.seed_comment_by(
                "card1",
                &format!("h{n:04}"),
                &format!("body {n}"),
                "alice",
                n,
            );
        }

        let unit = h.poll().expect("claimed");
        assert_eq!(unit.comments.len(), 1000, "the claim judged one window");
        let written: Vec<serde_json::Value> = serde_json::from_slice(
            &std::fs::read(dir.path().join("cards/card1/comments.json")).unwrap(),
        )
        .unwrap();
        let ids: Vec<&str> = written
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .filter(|id| id.starts_with('h'))
            .collect();
        let expected: Vec<String> = (1..=1200).map(|n| format!("h{n:04}")).collect();
        assert_eq!(ids, expected, "every comment, oldest first");
        assert_eq!(written.len(), 1201, "and the claim's own");
    }

    /// A claim won on a card whose files cannot be written is not kept, as one whose handle
    /// cannot be read is not: the claim comment is deleted, the error says what could not be
    /// written, no record is left and nothing is narrated, and a parked card is badged
    /// again.
    #[test]
    fn a_claim_whose_card_files_cannot_be_written_is_dropped() {
        let dir = TempDir::new("card-files-blocked");
        let blocked = dir.path().join("state");
        std::fs::write(&blocked, b"in the way").unwrap();
        let in_blocked = |cfg: BoardConfig| {
            Harness::in_dir(
                Arc::new(MockBoard::new()),
                cfg,
                identity("me"),
                Some(blocked.clone()),
            )
        };
        let h = in_blocked(cfg());
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let e = h.try_claim().err().expect("the poll fails");
        let said = e.to_string();
        assert!(
            said.starts_with(&format!(
                "trello write card files: cannot write {}",
                blocked.join("cards/card1").display()
            )),
            "{said}"
        );
        assert_eq!(e.stage(), "write card files");
        assert!(h.board.comments_on("card1").is_empty(), "the claim is gone");
        assert!(lock(&h.units.records).is_empty());
        assert!(h.diag.narrated().is_empty(), "nothing was claimed");

        let parked = in_blocked(two_lists_cfg());
        seed_two_lists(&parked.board);
        seed_answered_park(&parked.board, "Ideas 💡", "p0", None);
        parked.board.set_clock(1000);
        assert!(parked.try_claim().is_err());
        assert!(is_badged(&parked.board, "p0"), "badged again");
        assert!(!parked
            .board
            .comments_on("p0")
            .iter()
            .any(|c| is_claim(&c.text)));
    }

    /// A release of a `trello:` key no record holds — the plugin was restarted with no
    /// directory, or a second process on the same account found the key in afkd's journal —
    /// prunes every claim this account's member posted that nobody has renewed within the
    /// claim lifetime, but the ones carrying this process's current owner; keeps a claim
    /// posted or renewed within it, a claim by another member and every comment that is no
    /// claim; and moves the card to the bottom of its list.
    #[test]
    fn a_key_with_no_record_prunes_this_accounts_claims_but_the_current_owners() {
        let first = Harness::new(cfg(), "afkd-1");
        seed_source_card(&first.board, "card1");
        first.board.set_clock(1000);
        let unit = first.poll().expect("claimed by afkd-1");
        let board = &first.board;
        board.seed_comment_by("card1", "rival", &claim_text("afkd-9"), "mem-rival", 500);
        board.seed_comment_by(
            "card1",
            "ours",
            &claim_renewal_text("afkd-2", 3),
            SELF_ID,
            600,
        );
        board.seed_comment_by("card1", "other", &claim_text("afkd-3"), SELF_ID, 700);
        board.seed_comment_by("card1", "note", "see [afkd-claim] above", SELF_ID, 800);
        board.seed_comment_by("card1", "human", "looks stuck", "mem-otto", 900);
        // Another machine on this account may hold these two: one just posted, one posted
        // long ago and renewed just now.
        board.seed_comment_by(
            "card1",
            "fresh",
            &claim_text("afkd-4"),
            SELF_ID,
            live_secs(10),
        );
        board.seed_comment_by("card1", "renewed", &claim_text("afkd-5"), SELF_ID, 950);
        board.set_clock(live_secs(10));
        board
            .edit_comment("card1", "renewed", &claim_renewal_text("afkd-5", 1))
            .expect("renewed");

        let second = Harness::on_board(
            Arc::clone(&first.board),
            cfg(),
            "afkd-2",
            TEST_SERVICE,
            &[TEST_SERVICE],
        );
        assert_eq!(second.units.record_of("card1", &second.diag), None);
        let actions = first.board.actions().len();
        assert_eq!(second.release(&unit.key()), Some(true));

        let left: Vec<String> = first
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(left, ["rival", "ours", "note", "human", "fresh", "renewed"]);
        assert_eq!(
            first.board.actions()[actions..],
            [
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "c1000".into(),
                },
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "other".into(),
                },
                Action::Move {
                    card: "card1".into(),
                    list: "Up for Grabs".into(),
                    position: ListPosition::Bottom,
                },
            ]
        );
        assert!(second.diag.errs().is_empty(), "{:?}", second.diag.errs());
    }

    /// The card goes to the bottom of the `claim_from` list it sits in — the second list for
    /// a card in it, the first for one in the first list or in none — and a card the board
    /// has gone from is left alone, or a card that cannot be read goes to the first list.
    #[test]
    fn a_key_with_no_record_moves_the_card_to_the_bottom_of_its_claim_from_list() {
        for (list, to) in [
            ("Up for Grabs", "Up for Grabs"),
            ("Ideas 💡", "Ideas 💡"),
            ("In Progress", "Ideas 💡"),
        ] {
            let h = Harness::new(two_lists_cfg(), "afkd-2");
            seed_two_lists(&h.board);
            h.board.add_card(list, "stray", "Other", "Body");
            let before = h.board.actions().len();
            assert_eq!(h.release("trello:stray"), Some(true), "{list}");
            assert_eq!(
                h.board.actions()[before..],
                [Action::Move {
                    card: "stray".into(),
                    list: to.into(),
                    position: ListPosition::Bottom,
                }],
                "{list}"
            );
        }

        let h = Harness::new(two_lists_cfg(), "afkd-2");
        seed_two_lists(&h.board);
        h.board.vanish_on_read("card1");
        let before = h.board.actions().len();
        assert_eq!(h.release("trello:card1"), Some(true));
        assert_eq!(
            h.board.actions().len(),
            before,
            "a card that is gone is not moved"
        );

        let h = Harness::new(two_lists_cfg(), "afkd-2");
        seed_two_lists(&h.board);
        h.board.fail("read card");
        assert_eq!(h.release("trello:card1"), Some(true));
        assert_eq!(
            h.diag.errs(),
            ["trello read card: no response (mock failure)"]
        );
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "card1".into(),
                list: "Ideas 💡".into(),
                position: ListPosition::Bottom,
            })
        );
    }

    /// A delete that fails in a release with no record is not remembered: the claim was not
    /// known to be this service's, so no poll tries it again.
    #[test]
    fn a_failed_delete_in_an_unrecorded_release_is_not_tried_again() {
        let h = Harness::new(cfg(), "afkd-2");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "old", &claim_text("afkd-1"), SELF_ID, 500);
        h.board.set_clock(live_secs(60));
        h.board.fail("delete comment");
        assert_eq!(h.release("trello:card1"), Some(true));
        h.board.clear_failure();

        assert!(h.poll().is_some());

        assert_eq!(deletes_tried(&h.board), 1);
        assert!(comment_ids(&h.board, "card1").contains(&"old".to_string()));
    }

    /// A board that cannot be read for the claims leaves them, says so, and still moves the
    /// card and releases the key, so a failing board cannot loop the reap.
    #[test]
    fn an_unrecorded_release_is_best_effort() {
        let h = Harness::new(cfg(), "afkd-2");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "old", &claim_text("afkd-1"), 500);
        h.board.fail("read comments");
        assert_eq!(h.release("trello:card1"), Some(true));
        assert_eq!(
            h.diag.errs(),
            ["trello read comments: no response (mock failure)"]
        );
        assert_eq!(h.board.comments_on("card1").len(), 1, "the claim stays");
        assert!(has_move_to(&h.board, "Up for Grabs"));

        let h = Harness::new(cfg(), "afkd-2");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "old", &claim_text("afkd-1"), 500);
        h.board.fail("resolve member");
        assert_eq!(h.release("trello:card1"), Some(true));
        assert_eq!(
            h.diag.errs(),
            ["trello resolve member: no response (mock failure)"]
        );
        assert_eq!(h.board.comments_on("card1").len(), 1);
        assert!(has_move_to(&h.board, "Up for Grabs"));
    }

    /// The identity the harness arms with, as `owner`.
    fn identity(owner: &str) -> Identity {
        Identity {
            owner: owner.into(),
            service: TEST_SERVICE.into(),
            roster: vec![TEST_SERVICE.into()],
        }
    }

    /// With a directory, a claim's record is written there before the unit is handed over,
    /// and a restart — a new vendor half over the same directory, even under another owner —
    /// releases the key from the record: the claim comment it names deleted and the card
    /// returned to the list it was claimed from, with no read of the card's comments.
    #[test]
    fn a_restart_releases_from_the_record_in_the_directory() {
        let dir = TempDir::new("records");
        let first = Harness::in_dir(
            Arc::new(MockBoard::new()),
            two_lists_cfg(),
            identity("afkd-1"),
            Some(dir.path().to_path_buf()),
        );
        seed_two_lists(&first.board);
        first.board.set_clock(1000);
        let unit = first.poll().expect("claimed from the second list");

        let file = dir.path().join("claims/card1.json");
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).expect("the record is written")).unwrap();
        assert_eq!(
            written,
            serde_json::json!({"card_id": "card1", "claim_id": "c1000", "list_id": "Up for Grabs"})
        );

        let restarted = Harness::in_dir(
            Arc::clone(&first.board),
            two_lists_cfg(),
            identity("afkd-5151"),
            Some(dir.path().to_path_buf()),
        );
        let (actions, calls) = (first.board.actions().len(), first.board.calls().len());
        assert_eq!(restarted.release(&unit.key()), Some(true));
        assert_eq!(
            first.board.calls()[calls..],
            ["delete comment", "move card"]
        );
        assert_eq!(
            first.board.actions()[actions..],
            [
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "c1000".into(),
                },
                Action::Move {
                    card: "card1".into(),
                    list: "Up for Grabs".into(),
                    position: ListPosition::Bottom,
                },
            ]
        );
        assert!(!file.exists(), "the record goes with the release");
        assert!(restarted.diag.errs().is_empty());

        // Released twice, the key is an unrecorded one: nothing is left to prune.
        assert_eq!(restarted.release(&unit.key()), Some(true));
    }

    /// A delivered finish removes the record, in memory and in the directory; a held one
    /// keeps it for the release that follows.
    #[test]
    fn a_finish_removes_the_record_when_delivered_and_keeps_it_when_held() {
        let dir = TempDir::new("finish-records");
        let h = Harness::in_dir(
            Arc::new(MockBoard::new()),
            cfg(),
            identity("me"),
            Some(dir.path().to_path_buf()),
        );
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let file = dir.path().join("claims/card1.json");

        h.board.fail("delete comment");
        let held = h.beat(1, |_| proceed()).expect("held");
        assert!(file.exists(), "a held finish keeps its record");
        assert!(lock(&h.units.records).contains_key("card1"));
        h.board.clear_failure();
        assert_eq!(h.release(&held), Some(true));
        assert!(!file.exists() && lock(&h.units.records).is_empty());

        let unit = h.poll().expect("claimed again");
        assert!(file.exists(), "a new claim, a new record");
        assert!(h.run_script(&unit, &[proceed()]).delivered);
        assert!(!file.exists() && lock(&h.units.records).is_empty());
    }

    /// A record that cannot be written is diagnosed and the claim goes on: the record stays in
    /// memory, so a release in this process still finds the claim.
    #[test]
    fn a_record_that_cannot_be_written_stays_in_memory() {
        let dir = TempDir::new("unwritable");
        std::fs::write(dir.path().join("claims"), b"in the way").unwrap();
        let h = Harness::in_dir(
            Arc::new(MockBoard::new()),
            two_lists_cfg(),
            identity("afkd-1"),
            Some(dir.path().to_path_buf()),
        );
        seed_two_lists(&h.board);
        h.board.set_clock(1000);
        let unit = h.poll().expect("the claim goes on");
        let errs = h.diag.errs();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].starts_with("cannot record the claim on card card1 in "),
            "{}",
            errs[0]
        );
        assert_eq!(lock(&h.units.records)["card1"], unit.record());
        let calls = h.board.calls().len();
        assert_eq!(h.release(&unit.key()), Some(true));
        assert_eq!(h.board.calls()[calls..], ["delete comment", "move card"]);
    }

    // --- The files a card holds ---

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\xff\xfe--end";
    const PDF: &[u8] = b"%PDF-1.7\n\0\xe2\xe3\r\n%%EOF";

    /// The text of a file the reply carries inline.
    fn text_of(file: &WireFile) -> &str {
        match &file.source {
            crate::wire::FileSource::Text(text) => text,
            crate::wire::FileSource::From(from) => panic!("{} is copied from {from}", file.path),
        }
    }

    /// A harness keeping its state in `dir`, over a board with the two lists a claim needs
    /// and one card, `card1`, titled `Title` and described `description`.
    fn files_harness(dir: &TempDir, description: &str) -> Harness {
        let h = Harness::in_dir(
            Arc::new(MockBoard::new()),
            cfg(),
            identity("me"),
            Some(dir.path().to_path_buf()),
        );
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("Up for Grabs", "card1", "Title", description);
        h.board.set_clock(1000);
        h
    }

    /// The folder `card1`'s files are downloaded into under `dir`.
    fn files_dir(dir: &TempDir) -> PathBuf {
        dir.path().join("task-files").join("trello-card1")
    }

    /// The two `from` entries every claim with a state directory ends its files with: the
    /// card's description and its comments, under `dir`.
    fn card_file_entries(dir: &TempDir) -> [WireFile; 2] {
        let folder = dir.path().join("cards/card1");
        [
            WireFile::from_path(
                "task/description.md",
                folder.join("description.md").to_str().unwrap(),
            ),
            WireFile::from_path(
                "task/comments.json",
                folder.join("comments.json").to_str().unwrap(),
            ),
        ]
    }

    /// A card whose description embeds a PNG and whose comment links a PDF: both are
    /// downloaded byte for byte, the brief points each at its relative name with no Trello
    /// url left, the handle's description stays Trello's own text, and each file rides as a
    /// `from` entry beside the brief, the card's two files last.
    #[test]
    fn the_brief_points_at_the_files_and_each_rides_as_a_from_entry() {
        let dir = TempDir::new("files");
        let png = crate::board::mock_file_url("card1", "a1", "shot.png");
        let pdf = crate::board::mock_file_url("card1", "a2", "report.pdf");
        let description = format!("Crash on start:\n\n![shot.png]({png})");
        let h = files_harness(&dir, &description);
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        h.board.seed_upload("card1", "a2", "report.pdf", PDF, 20);
        h.board.seed_comment_by(
            "card1",
            "h1",
            &format!("The spec: [report.pdf]({pdf})"),
            "alice",
            100,
        );

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        let wire = h.units.wire_unit(&unit, &fetched);

        let folder = files_dir(&dir);
        assert_eq!(
            text_of(&wire.files[0]),
            format!(
                "Title\n\nCrash on start:\n\n![shot.png](<shot.png>)\n\n## New comments\n\n\
                 **alice:** The spec: [report.pdf](<report.pdf>)\n{BRIEF_NOTE}"
            )
        );
        assert!(!text_of(&wire.files[0]).contains("mock.trello.test"));
        let [description_entry, comments_entry] = card_file_entries(&dir);
        assert_eq!(
            wire.files[1..],
            [
                WireFile::from_path("task/shot.png", folder.join("shot.png").to_str().unwrap()),
                WireFile::from_path(
                    "task/report.pdf",
                    folder.join("report.pdf").to_str().unwrap()
                ),
                description_entry,
                comments_entry,
            ]
        );
        assert_eq!(std::fs::read(folder.join("shot.png")).unwrap(), PNG);
        assert_eq!(std::fs::read(folder.join("report.pdf")).unwrap(), PDF);
        assert_eq!(wire.fields.description, description, "Trello's own text");
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    /// An upload no text links is downloaded too and listed under `## Files`, an image
    /// embedded; a link attachment is no file, and nothing is read of it.
    #[test]
    fn an_attachment_only_file_is_listed_under_files() {
        let dir = TempDir::new("files-only");
        let h = files_harness(&dir, "Body");
        h.board.seed_upload("card1", "a1", "log.PNG", PNG, 100);
        h.board
            .seed_link_attachment("card1", "l1", "docs", "https://example.com/docs", 150);
        h.board
            .seed_upload("card1", "a2", "notes.txt", b"n\r\n", 200);

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        let wire = h.units.wire_unit(&unit, &fetched);

        assert_eq!(
            text_of(&wire.files[0]),
            format!(
                "Title\n\nBody\n\n## Files\n\n\
                 These files are attached to the card, and are downloaded beside this brief:\n\n\
                 - ![log.PNG](<log.PNG>)\n\
                 - [notes.txt](<notes.txt>)\n{BRIEF_NOTE}"
            )
        );
        assert_eq!(wire.files.len(), 5);
        let folder = files_dir(&dir);
        assert_eq!(std::fs::read(folder.join("log.PNG")).unwrap(), PNG);
        assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"n\r\n");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    /// A file that cannot be downloaded never fails the claim: the one that could be is in
    /// the folder and linked by name, the one that could not keeps its Trello link, and the
    /// log says which and why.
    #[test]
    fn a_file_that_fails_keeps_its_trello_link_and_is_diagnosed() {
        let dir = TempDir::new("files-fail");
        let png = crate::board::mock_file_url("card1", "a1", "shot.png");
        let gone = crate::board::mock_file_url("card1", "a9", "gone.pdf");
        let h = files_harness(&dir, &format!("![shot.png]({png}) and [gone.pdf]({gone})"));
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert_eq!(fetched.len(), 1);
        assert_eq!(
            text_of(&h.units.wire_unit(&unit, &fetched).files[0]),
            format!("Title\n\n![shot.png](<shot.png>) and [gone.pdf]({gone}){BRIEF_NOTE}")
        );
        assert_eq!(
            h.diag.errs(),
            [format!(
                "card \"Title\" (card1): the file at {gone} is not downloaded, and a link to it \
                 in the brief stays a Trello link for the skill's download_attachment.py — \
                 trello download attachment: board returned status 404"
            )]
        );
        let folder = files_dir(&dir);
        assert_eq!(std::fs::read(folder.join("shot.png")).unwrap(), PNG);
        assert!(!folder.join("gone.pdf").exists());
    }

    /// Every download failing leaves the claim intact: the unit is handed over with the
    /// brief as Trello wrote it, one line per file, and an upload only attached is left out.
    #[test]
    fn every_download_failing_leaves_the_brief_as_trello_wrote_it() {
        let dir = TempDir::new("files-down");
        let png = crate::board::mock_file_url("card1", "a1", "shot.png");
        let h = files_harness(&dir, &format!("![shot.png]({png})"));
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        let only = h.board.seed_upload("card1", "a2", "only.pdf", PDF, 20);
        h.board.fail_status("download attachment", 503);

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert!(fetched.is_empty());
        let wire = h.units.wire_unit(&unit, &fetched);
        let [description_entry, comments_entry] = card_file_entries(&dir);
        assert_eq!(
            wire.files,
            [
                WireFile::text(
                    "task/README.md",
                    format!("Title\n\n![shot.png]({png}){BRIEF_NOTE}")
                ),
                description_entry,
                comments_entry,
            ]
        );
        let errs = h.diag.errs();
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(
            errs[0].contains(&png) && errs[1].contains(&only),
            "{errs:?}"
        );
        assert!(errs[0].ends_with("trello download attachment: board returned status 503"));
    }

    /// An attachments read that fails is said, and the claim goes on with the files the text
    /// links alone: the linked one is downloaded, and the attachment-only one is not.
    #[test]
    fn a_failed_attachments_read_leaves_the_text_links_alone() {
        let dir = TempDir::new("files-read");
        let png = crate::board::mock_file_url("card1", "a1", "shot.png");
        let h = files_harness(&dir, &format!("![shot.png]({png})"));
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        h.board.seed_upload("card1", "a2", "only.pdf", PDF, 20);
        h.board.fail("read attachments");

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert_eq!(
            fetched.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["shot.png"]
        );
        assert_eq!(
            text_of(&h.units.wire_unit(&unit, &fetched).files[0]),
            format!("Title\n\n![shot.png](<shot.png>){BRIEF_NOTE}")
        );
        assert_eq!(
            h.diag.errs(),
            [
                "card \"Title\" (card1): its attachments are not read, so only the files its \
                 text links are downloaded — trello read attachments: no response (mock failure)"
            ]
        );
    }

    /// With no state directory nothing is downloaded, nothing is asked of the board for it,
    /// and every link stays Trello's.
    #[test]
    fn with_no_state_dir_nothing_is_downloaded_and_every_link_stays_trellos() {
        let png = crate::board::mock_file_url("card1", "a1", "shot.png");
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board.add_card(
            "Up for Grabs",
            "card1",
            "Title",
            &format!("![shot.png]({png})"),
        );
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        h.board.seed_upload("card1", "a2", "only.pdf", PDF, 20);
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed");
        let calls = h.board.calls().len();
        assert_eq!(h.units.task_files_dir(&unit.key()), None);
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert!(fetched.is_empty());
        assert_eq!(h.board.calls().len(), calls, "no request for a file");
        let wire = h.units.wire_unit(&unit, &fetched);
        assert_eq!(
            wire.files,
            [WireFile::text(
                "task/README.md",
                format!("Title\n\n![shot.png]({png})")
            )]
        );
        assert!(h.diag.errs().is_empty());
    }

    /// Two files of one name are two files: the second is numbered, and none is
    /// `README.md`, the file afkd frames, or `description.md` or `comments.json`, the
    /// card's own files.
    #[test]
    fn a_duplicate_name_is_numbered_and_readme_is_never_taken() {
        let dir = TempDir::new("files-names");
        let h = files_harness(&dir, "Body");
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        h.board.seed_upload("card1", "a2", "shot.png", b"two", 20);
        h.board
            .seed_upload("card1", "a3", "README.md", b"# mine", 30);
        h.board
            .seed_upload("card1", "a4", "description.md", b"# theirs", 40);

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert_eq!(
            fetched.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["shot.png", "shot-2.png", "README-2.md", "description-2.md"]
        );
        let wire = h.units.wire_unit(&unit, &fetched);
        assert_eq!(
            wire.files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            [
                "task/README.md",
                "task/shot.png",
                "task/shot-2.png",
                "task/README-2.md",
                "task/description-2.md",
                "task/description.md",
                "task/comments.json",
            ]
        );
        let folder = files_dir(&dir);
        assert_eq!(std::fs::read(folder.join("shot.png")).unwrap(), PNG);
        assert_eq!(std::fs::read(folder.join("shot-2.png")).unwrap(), b"two");
        assert_eq!(
            std::fs::read(folder.join("description-2.md")).unwrap(),
            b"# theirs"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("cards/card1/description.md")).unwrap(),
            "Body",
            "the card's own file is not the upload"
        );
        assert_eq!(
            std::fs::read(folder.join("README-2.md")).unwrap(),
            b"# mine"
        );
    }

    /// An upload over 10 MiB is said and skipped, whether a text links it or not, and the
    /// rest are downloaded.
    #[test]
    fn an_upload_over_the_cap_is_said_and_skipped() {
        let dir = TempDir::new("files-big");
        let big = crate::board::mock_file_url("card1", "a1", "big.bin");
        let h = files_harness(&dir, &format!("[big.bin]({big})"));
        let size = MAX_ATTACHMENT_BYTES + 1;
        h.board
            .seed_upload_sized("card1", "a1", "big.bin", b"x", size, 10);
        let other = h
            .board
            .seed_upload_sized("card1", "a2", "huge.bin", b"x", size, 20);
        h.board.seed_upload("card1", "a3", "ok.txt", b"ok", 30);

        let unit = h.poll().expect("claimed");
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert_eq!(
            fetched.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["ok.txt"]
        );
        let errs = h.diag.errs();
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(
            errs[0].contains(&format!("{big} is {size} bytes, over the 10 MiB")),
            "{errs:?}"
        );
        assert!(errs[1].contains(&other), "{errs:?}");
        assert_eq!(
            text_of(&h.units.wire_unit(&unit, &fetched).files[0]),
            format!(
                "Title\n\n[big.bin]({big})\n\n## Files\n\n\
                 These files are attached to the card, and are downloaded beside this brief:\n\n\
                 - [ok.txt](<ok.txt>)\n{BRIEF_NOTE}"
            )
        );
    }

    /// A claim's folder starts empty, and `remove_task_files` takes it away with what it
    /// holds; removing one that is not there says nothing.
    #[test]
    fn the_folder_is_cleared_for_a_claim_and_removed_with_it() {
        let dir = TempDir::new("files-clear");
        let h = files_harness(&dir, "Body");
        h.board.seed_upload("card1", "a1", "shot.png", PNG, 10);
        let folder = files_dir(&dir);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("stale.txt"), b"a crashed child's").unwrap();

        let unit = h.poll().expect("claimed");
        assert_eq!(h.units.task_files_dir(&unit.key()), Some(folder.clone()));
        let fetched = h.units.fetch_files(&unit, &h.diag);
        assert_eq!(fetched.len(), 1);
        assert!(!folder.join("stale.txt").exists());
        assert!(folder.join("shot.png").is_file());

        h.units.remove_task_files(&unit.key(), &h.diag);
        assert!(!folder.exists());
        h.units.remove_task_files(&unit.key(), &h.diag);
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    /// An exhausted run's `finish` is delivered too, so its entry is cleared rather than
    /// read as a crash victim on the next start.
    #[test]
    fn an_exhausted_run_is_delivered_too() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let unit = h.poll().expect("claimed");
        let run = h.run_script(&unit, &[fault("boom")]);
        assert_eq!(run.outcome, UnitOutcome::Failed);
        assert!(run.delivered);
    }

    /// A unit that never reached `finish` — its run died, or its `on_claim` failed — has
    /// nothing recorded as owed, so its `release` takes the crash-victim arm: prune the
    /// claim, move the card back to the list the poll reads.
    #[test]
    fn a_unit_that_never_finished_is_reversed_by_release() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        let unit = h.poll().expect("claimed");
        move_card_to(&h.board, "card1", "In Progress");
        let before = h.board.actions().len();

        assert_eq!(h.release(&unit.key()), Some(true));
        assert_eq!(
            h.board.actions()[before..],
            [
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "c1000".into(),
                },
                Action::Move {
                    card: "card1".into(),
                    list: "Up for Grabs".into(),
                    position: ListPosition::Bottom,
                },
            ],
        );
    }

    #[test]
    fn reaps_a_stranded_card_by_pruning_the_claim_and_moving_it_back() {
        // A previous run claimed `card1` (its `on_claim` moved it into "In Progress",
        // where this process never polls) and crashed.
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board.add_card("In Progress", "card1", "Title", "Body");
        h.board
            .seed_comment("card1", "claim1", &claim_text("me"), 500);

        assert_eq!(h.release("card1#claim1"), Some(true));

        assert_eq!(
            h.board.actions(),
            vec![
                Action::DeleteComment {
                    card: "card1".into(),
                    comment: "claim1".into(),
                },
                Action::Move {
                    card: "card1".into(),
                    list: "Up for Grabs".into(),
                    position: ListPosition::Bottom,
                },
            ],
        );
        assert_eq!(
            h.board
                .list_cards("Up for Grabs")
                .unwrap()
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            vec!["card1"],
        );
        assert!(h.board.comments_on("card1").is_empty());
    }

    /// The reversal is best-effort: a board failure is diagnosed and the key still
    /// released, so a persistently-failing board cannot loop the reap.
    #[test]
    fn a_reversal_the_board_refuses_is_logged_and_still_releases() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "claim1", &claim_text("me"), 500);
        h.board.fail("move card");

        assert_eq!(h.release("card1#claim1"), Some(true));
        assert_eq!(
            h.diag.errs(),
            ["trello move card: no response (mock failure)"]
        );
        assert!(
            h.board.comments_on("card1").is_empty(),
            "the claim still went"
        );
    }

    #[test]
    fn reap_drops_an_unparseable_victim_key_without_a_board_call() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");

        assert_eq!(h.release("garbage"), None);
        assert!(
            h.board.calls().is_empty(),
            "an unparseable key names no card"
        );
    }

    // --- An undelivered finish holds the claim (ADR-0059 amendment) ---

    /// The dead-board fixture: a failed card whose claim cannot be released — the board
    /// refuses every delete — driven through exactly one beat. The key the `held` finish
    /// leaves.
    fn a_run_whose_release_cannot_land() -> (Harness, String) {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_list("Backlog");
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h
            .beat(1, |_| fault("cargo test: 3 failed"))
            .expect("the finish is held");
        (h, held)
    }

    #[test]
    fn an_undelivered_finish_holds_the_claim_instead_of_releasing_it() {
        let (h, held) = a_run_whose_release_cannot_land();
        assert_eq!(held, "trello:card1");
        assert!(
            h.board
                .comments_on("card1")
                .iter()
                .any(|c| is_claim(&c.text)),
            "the lease is held while the finish is owed: {:?}",
            h.board.comments_on("card1"),
        );
    }

    /// The next `release` delivers what is owed — the claim's release alone — and replays
    /// nothing a slot did: those are afkd's, and afkd retries none.
    #[test]
    fn the_next_release_delivers_the_owed_release_and_frees_the_key() {
        let (h, held) = a_run_whose_release_cannot_land();
        h.board.clear_failure();
        let before = h.board.actions().len();

        assert_eq!(h.release(&held), Some(true));

        assert_eq!(
            h.board.actions()[before..],
            [Action::DeleteComment {
                card: "card1".into(),
                comment: "c1000".into(),
            }],
        );
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_claim(&c.text)));
    }

    #[test]
    fn a_release_only_failure_is_retried_with_no_card_move() {
        // A discuss service's shape: no hook actions at all, so only the lease
        // release can fail — and the retry prunes the comment WITHOUT moving the card.
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "h1", HUMAN_ASK, "human", 100);
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h.beat(1, |_| proceed()).expect("held");
        assert_eq!(held, "trello:card1");
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .any(|c| is_claim(&c.text)));

        h.board.clear_failure();
        assert_eq!(h.release(&held), Some(true));
        assert!(
            h.board
                .comments_on("card1")
                .iter()
                .all(|c| !is_claim(&c.text)),
            "the orphaned marker is pruned by the retry",
        );
        assert!(
            !h.board
                .actions()
                .iter()
                .any(|a| matches!(a, Action::Move { .. })),
            "a card with no hook actions is never moved, saw {:?}",
            h.board.actions(),
        );
    }

    /// The board that cannot be reached is asked again beat after beat for the retry
    /// window, however many beats that is; past it the card is handed back to the source
    /// list for a human, and its claim — still out of reach — is remembered for a later
    /// poll to delete.
    #[test]
    fn a_finish_owed_past_the_retry_window_returns_the_card_to_the_source_list() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h.beat(1, |_| fault("boom")).expect("held");

        let mut verdicts = Vec::new();
        for gap in [0, 60, 25 * 60, 34 * 60 - 1, 1] {
            h.clock.advance(Duration::from_secs(gap));
            verdicts.push(h.release(&held));
        }
        assert_eq!(
            verdicts,
            [
                Some(false),
                Some(false),
                Some(false),
                Some(false),
                Some(true)
            ],
            "kept for the hour, then handed back"
        );

        let give_ups: Vec<String> = h
            .diag
            .errs()
            .into_iter()
            .filter(|l| l.contains("giving up on the finish"))
            .collect();
        assert_eq!(
            give_ups,
            vec![
                "giving up on the finish for card \"Title\" (card1) after 1h: the claim release \
                 still owed — trello delete comment: no response (mock failure); returning it to \
                 \"Up for Grabs\""
            ],
        );
        assert_eq!(
            h.board.actions().last(),
            Some(&Action::Move {
                card: "card1".into(),
                list: "Up for Grabs".into(),
                position: ListPosition::Bottom,
            }),
        );
    }

    /// A board that answers and refuses what is owed is not asked again: the first beat
    /// that hears the refusal hands the card back.
    #[test]
    fn a_finish_the_board_refuses_returns_the_card_on_the_first_beat() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h.beat(1, |_| fault("boom")).expect("held");

        h.board.fail_status("delete comment", 403);
        h.clock.advance(Duration::from_secs(60));
        assert_eq!(h.release(&held), Some(true));
        assert!(h.diag.errs().contains(
            &"giving up on the finish for card \"Title\" (card1) after 1m: the claim release \
              still owed — trello delete comment: board returned status 403; returning it to \
              \"Up for Grabs\""
                .to_string()
        ));
        assert!(has_move_to(&h.board, "Up for Grabs"));
    }

    /// A claim the board says is already gone is released, not reversed: the release
    /// whose reply was lost had landed, and the card stays where its slot put it.
    #[test]
    fn a_claim_already_gone_is_released_and_the_card_stays_put() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("delete comment");
        let held = h.beat(1, |_| fault("boom")).expect("held");
        // The slot afkd runs after the held finish puts the card in Review.
        move_card_to(&h.board, "card1", "Review");

        h.board.clear_failure();
        h.board
            .delete_comment("card1", "c1000")
            .expect("the lost release lands after all");
        let moves = h.board.actions().len();
        assert_eq!(h.release(&held), Some(true));
        assert!(
            !h.board.actions()[moves..]
                .iter()
                .any(|a| matches!(a, Action::Move { .. })),
            "no reversal: {:?}",
            h.board.actions()
        );
        assert!(!h.diag.errs().iter().any(|l| l.contains("giving up")));
    }

    /// `finish` reports an undelivered finish, and the board sees exactly the calls the
    /// finish makes: the watermark, then the refused release — nothing else.
    #[test]
    fn an_undelivered_finish_adds_no_board_traffic() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        h.board.fail("delete comment");

        assert!(!h.units.finish(
            &claimed_unit("card1"),
            UnitOutcome::Clean,
            &Facts::none(),
            h.clock.now(),
            &h.diag,
        ));
        assert_eq!(h.board.calls(), vec!["post comment", "delete comment"]);
    }

    #[test]
    fn a_steady_state_poll_adds_no_board_traffic_per_beat() {
        // An idle poll costs three requests flat: the parked scan's whole-board read,
        // then the list resolve and the card read. Nothing is badged, so no card is read
        // in full and no member is resolved.
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        for _ in 0..4 {
            assert!(h.poll().is_none());
        }
        assert_eq!(
            h.board.calls(),
            ["board cards", "resolve list", "list cards"].repeat(4),
        );
        assert!(h.board.card_reads().is_empty());
    }

    // --- The `only_labels` intake gate ---

    fn labelled_cfg(label: &str) -> BoardConfig {
        BoardConfig {
            only_labels: Some(vec![label.to_string()]),
            ..cfg()
        }
    }

    #[test]
    fn only_labels_claims_only_a_labelled_card() {
        let h = Harness::new(labelled_cfg("Redo"), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.seed_card_label("card2", "Redo");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        assert!(h.board.comments_on("card1").is_empty());
    }

    #[test]
    fn only_labels_with_no_labelled_card_claims_nothing() {
        let h = Harness::new(labelled_cfg("Redo"), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.set_clock(1000);

        let claimed = h
            .try_claim()
            .expect("an empty eligible set is not an error");
        assert!(claimed.is_none());
        assert!(h.board.comments_on("card1").is_empty());
        assert!(h.board.comments_on("card2").is_empty());
    }

    #[test]
    fn only_labels_requires_every_label_it_names() {
        let h = Harness::new(
            BoardConfig {
                only_labels: Some(vec!["Redo".into(), "Ready".into()]),
                ..cfg()
            },
            "me",
        );
        seed_source_card(&h.board, "redo-only");
        h.board.seed_card_label("redo-only", "Redo");
        h.board.add_card("Up for Grabs", "ready-only", "R", "Body");
        h.board.seed_card_label("ready-only", "Ready");
        h.board.add_card("Up for Grabs", "both", "B", "Body");
        h.board.seed_card_label("both", "Ready");
        h.board.seed_card_label("both", "Redo");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("both"));
        assert!(h.board.comments_on("redo-only").is_empty());
        assert!(h.board.comments_on("ready-only").is_empty());
    }

    #[test]
    fn only_labels_and_only_members_both_must_hold() {
        let both_cfg = BoardConfig {
            only_members: Some(vec![MemberRef::SelfMember]),
            only_labels: Some(vec!["Redo".into()]),
            ..cfg()
        };
        let h = Harness::new(both_cfg, "me");
        seed_source_card(&h.board, "label-only");
        h.board.seed_card_label("label-only", "Redo");
        h.board.add_card("Up for Grabs", "member-only", "M", "Body");
        h.board.seed_card_member("member-only", SELF_ID);
        h.board.add_card("Up for Grabs", "both", "B", "Body");
        h.board.seed_card_member("both", SELF_ID);
        h.board.seed_card_label("both", "Redo");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("both"));
        assert!(h.board.comments_on("label-only").is_empty());
        assert!(h.board.comments_on("member-only").is_empty());
    }

    // --- The `skip_labels` negative intake gate ---

    #[test]
    fn skip_labels_skips_a_carrying_card() {
        let cfg = BoardConfig {
            skip_labels: vec!["Hold".into()],
            ..cfg()
        };
        let h = Harness::new(cfg, "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_card_label("card1", "Hold");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        assert!(h.board.comments_on("card1").is_empty());
    }

    #[test]
    fn skip_labels_wins_over_only_labels() {
        let cfg = BoardConfig {
            only_labels: Some(vec!["Redo".into()]),
            skip_labels: vec!["Hold".into()],
            ..cfg()
        };
        let h = Harness::new(cfg, "me");
        seed_source_card(&h.board, "both");
        h.board.seed_card_label("both", "Redo");
        h.board.seed_card_label("both", "Hold");
        h.board.add_card("Up for Grabs", "redo-only", "R", "Body");
        h.board.seed_card_label("redo-only", "Redo");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("redo-only"));
        assert!(h.board.comments_on("both").is_empty());
    }

    #[test]
    fn skip_labels_excludes_any_of_many() {
        let cfg = BoardConfig {
            skip_labels: vec!["Hold".into(), "WIP".into()],
            ..cfg()
        };
        let h = Harness::new(cfg, "me");
        seed_source_card(&h.board, "wip");
        h.board.seed_card_label("wip", "WIP");
        h.board.add_card("Up for Grabs", "clean", "C", "Body");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("clean"));
        assert!(h.board.comments_on("wip").is_empty());
    }

    // --- The `min_age` age intake gate ---

    fn min_age_cfg(min_age: Duration) -> BoardConfig {
        BoardConfig { min_age, ..cfg() }
    }

    /// A creation time `secs` seconds before real now. The gate reads the host clock
    /// directly, so the tests date their *cards* against that same clock.
    fn born_ago(secs: u64) -> Option<SystemTime> {
        Some(SystemTime::now() - Duration::from_secs(secs))
    }

    /// The epoch second `ago` seconds before real now — a *comment* post time dated
    /// against the host clock, since [`has_live_claim`] reads [`SystemTime::now`].
    fn live_secs(ago: u64) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - ago
    }

    const TEN_MINUTES: Duration = Duration::from_secs(600);

    #[test]
    fn min_age_unset_reads_no_creation_time() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_card_created_at("card1", None);
        h.board.seed_card_created_action("card1", SystemTime::now());
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
        assert_eq!(h.board.created_at_calls(), 0);
    }

    #[test]
    fn a_card_younger_than_min_age_is_not_claimed_or_written_to() {
        let cfg = BoardConfig {
            min_age: TEN_MINUTES,
            ..cfg()
        };
        let h = Harness::new(cfg, "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_card_created_at("card1", born_ago(60));
        h.board.set_clock(1000);

        let claimed = h
            .try_claim()
            .expect("a card that is merely young is not an error");
        assert!(claimed.is_none());
        assert!(h.board.comments_on("card1").is_empty(), "no claim comment");
        assert_eq!(h.board.actions(), vec![], "nothing written");
        assert_eq!(h.board.created_at_calls(), 0);

        h.board.seed_card_created_at("card1", born_ago(660));
        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn a_card_dated_in_the_future_is_treated_as_newborn() {
        let h = Harness::new(min_age_cfg(TEN_MINUTES), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_card_created_at("card1", Some(SystemTime::now() + Duration::from_secs(3600)));
        h.board.set_clock(1000);

        assert!(h.try_claim().expect("not an error").is_none());
        assert!(h.board.comments_on("card1").is_empty());
    }

    #[test]
    fn a_young_head_card_does_not_block_an_older_one() {
        let h = Harness::new(min_age_cfg(TEN_MINUTES), "me");
        seed_source_card(&h.board, "fresh");
        h.board
            .add_card("Up for Grabs", "settled", "Second", "Body");
        h.board.seed_card_created_at("fresh", born_ago(5));
        h.board.seed_card_created_at("settled", born_ago(3600));
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("settled"));
        assert!(h.board.comments_on("fresh").is_empty());
    }

    #[test]
    fn an_old_card_with_a_fresh_comment_is_still_claimed() {
        let h = Harness::new(
            BoardConfig {
                min_age: TEN_MINUTES,
                ..discuss_cfg(DiscussWith::Anyone)
            },
            "me",
        );
        seed_source_card(&h.board, "card1");
        h.board.seed_card_created_at("card1", born_ago(3600));
        let now_secs = live_secs(0);
        h.board
            .seed_comment_by("card1", "a1", "answered", SELF_ID, now_secs - 10);
        h.board
            .seed_comment_by("card1", "h1", "one more thing", "human", now_secs - 2);
        h.board.set_clock(now_secs);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn min_age_composes_with_the_other_gates() {
        let cfg = BoardConfig {
            only_members: Some(vec![MemberRef::SelfMember]),
            only_labels: Some(vec!["ready".into()]),
            skip_labels: vec!["blocked".into()],
            min_age: TEN_MINUTES,
            ..cfg()
        };
        let h = Harness::new(cfg, "me");
        h.board.add_list("Up for Grabs");
        for (id, age, labels, assigned) in [
            ("young", 30, vec!["ready"], true),
            ("unlabelled", 3600, vec![], true),
            ("denied", 3600, vec!["ready", "blocked"], true),
            ("unassigned", 3600, vec!["ready"], false),
            ("eligible", 3600, vec!["ready"], true),
        ] {
            h.board.add_card("Up for Grabs", id, "Title", "Body");
            h.board.seed_card_created_at(id, born_ago(age));
            for label in labels {
                h.board.seed_card_label(id, label);
            }
            if assigned {
                h.board.seed_card_member(id, SELF_ID);
            }
        }
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("eligible"));
        for skipped in ["young", "unlabelled", "denied", "unassigned"] {
            assert!(h.board.comments_on(skipped).is_empty(), "{skipped}");
        }
    }

    #[test]
    fn a_card_held_back_by_age_costs_no_comment_read() {
        let h = Harness::new(
            BoardConfig {
                min_age: TEN_MINUTES,
                ..discuss_cfg(DiscussWith::Anyone)
            },
            "me",
        );
        seed_source_card(&h.board, "card1");
        h.board.seed_card_created_at("card1", born_ago(60));
        h.board.set_clock(1000);
        h.board.fail("read comments");

        let claimed = h.try_claim().expect("the comment read must never happen");
        assert!(claimed.is_none());
    }

    #[test]
    fn an_undated_card_is_judged_by_asking_the_board() {
        for (age, claimed) in [(60, false), (660, true)] {
            let h = Harness::new(min_age_cfg(TEN_MINUTES), "me");
            seed_source_card(&h.board, "card1");
            h.board.seed_card_created_at("card1", None);
            h.board
                .seed_card_created_action("card1", SystemTime::now() - Duration::from_secs(age));
            h.board.set_clock(1000);

            let picked = h.try_claim().expect("not an error").is_some();
            assert_eq!(picked, claimed, "a {age}s-old card");
            assert_eq!(h.board.created_at_calls(), 1, "asked once, for that card");
        }
    }

    #[test]
    fn a_failed_creation_read_surfaces_as_a_board_error() {
        let h = Harness::new(min_age_cfg(TEN_MINUTES), "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_card_created_at("card1", None);
        h.board.fail("read card created");

        let Err(err) = h.try_claim() else {
            panic!("a board fault is an error, not an eligible card");
        };
        assert_eq!(err.stage(), "read card created");
        assert!(h.poll().is_none());
        assert_eq!(
            h.diag.errs(),
            ["trello read card created: no response (mock failure)"]
        );
        assert!(h.board.comments_on("card1").is_empty());
    }

    // --- The `discuss_with` grooming gate ---

    fn discuss_cfg(dw: DiscussWith) -> BoardConfig {
        BoardConfig {
            discuss_with: Some(dw),
            ..cfg()
        }
    }

    fn alice_only() -> DiscussWith {
        DiscussWith::Members(vec![MemberRef::Username("alice".into())])
    }

    #[test]
    fn discuss_anyone_fires_on_first_sight() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "h1", "please groom this", "human", 100);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn discuss_anyone_stays_quiet_after_afkd_then_refires() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "h1", "first ask", "human", 100);
        h.board
            .seed_comment_by("card1", "a1", "answered", SELF_ID, 200);
        h.board.set_clock(1000);

        assert!(h.poll().is_none(), "quiet poll 1");
        assert!(h.poll().is_none(), "quiet poll 2");
        h.board
            .seed_comment_by("card1", "h2", "one more thing", "human", 300);
        assert_eq!(h.poll_claim().as_deref(), Some("card1"), "refires");
    }

    #[test]
    fn discuss_anyone_collapses_multiple_human_comments() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "h1", "point one", "human", 100);
        h.board
            .seed_comment_by("card1", "h2", "point two", "human", 200);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"), "claims once");
        // The claim afkd just posted is not speech, and it is stale to the wall clock;
        // what holds the second poll off is losing the race to it.
        assert!(h.poll().is_none(), "both human comments were the one turn");
    }

    #[test]
    fn discuss_whitelist_only_named_author_fires_after_first_sight() {
        let harness = || {
            let h = Harness::new(discuss_cfg(alice_only()), "me");
            h.board.seed_board_member("alice", "ma");
            h.board.seed_board_member("bob", "mb");
            seed_source_card(&h.board, "card1");
            h.board
                .seed_comment_by("card1", "self1", "groomed", SELF_ID, 50);
            h.board.set_clock(1000);
            h
        };

        let bob = harness();
        bob.board
            .seed_comment_by("card1", "b1", "bob says", "mb", 100);
        assert!(bob.poll().is_none(), "a disallowed author does not fire");

        let alice = harness();
        alice
            .board
            .seed_comment_by("card1", "a1", "alice says", "ma", 100);
        assert_eq!(alice.poll_claim().as_deref(), Some("card1"));

        let both = harness();
        both.board
            .seed_comment_by("card1", "a1", "alice says", "ma", 100);
        both.board
            .seed_comment_by("card1", "b1", "bob says", "mb", 200);
        assert_eq!(
            both.poll_claim().as_deref(),
            Some("card1"),
            "bob-after-alice still fires"
        );
    }

    #[test]
    fn discuss_fires_on_first_sight_with_zero_comments_for_anyone_and_a_named_list() {
        for dw in [DiscussWith::Anyone, alice_only()] {
            let h = Harness::new(discuss_cfg(dw.clone()), "me");
            h.board.seed_board_member("alice", "ma");
            seed_source_card(&h.board, "card1");
            h.board.set_clock(1000);
            assert_eq!(h.poll_claim().as_deref(), Some("card1"), "{dw:?}");
        }
    }

    #[test]
    fn discuss_named_list_fires_on_first_sight_despite_disallowed_comment() {
        let h = Harness::new(discuss_cfg(alice_only()), "me");
        h.board.seed_board_member("alice", "ma");
        h.board.seed_board_member("bob", "mb");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "b1", "bob says", "mb", 100);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn discuss_self_authored_comment_does_not_refire() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_by("card1", "h1", "earlier ask", "human", 100);
        h.board
            .seed_comment_by("card1", "self1", "a bare self comment", SELF_ID, 200);
        h.board.set_clock(1000);

        assert!(h.poll().is_none(), "a self comment bounds the tail");
    }

    /// A groomed card whose thread ends on a human's reply and then a comment of afkd's
    /// own, that tail comment left to the caller. `set_clock(5000)` puts the tail ~56 years
    /// in the past to the wall clock, so it is stale to [`has_live_claim`] and the claim
    /// path is the arm under test.
    fn wedged_grooming_card(tail: &str) -> Harness {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_comment_by(
            "card1",
            "self1",
            "two questions, then:\n\n1. 看起来不对 — is §2's boundary the watermark?\n\
             2. or afkd's last reply? 🙂\n",
            SELF_ID,
            50,
        );
        h.board
            .seed_comment_by("card1", "h1", "ok finalize", "human", 195);
        h.board
            .seed_comment_by("card1", "orphan", tail, SELF_ID, 200);
        h.board.set_clock(5000);
        h
    }

    #[test]
    fn discuss_orphaned_claim_marker_does_not_bound_the_tail() {
        let h = wedged_grooming_card(&claim_text("me"));
        assert_eq!(
            h.poll_claim().as_deref(),
            Some("card1"),
            "an aged-out orphan bounds nothing"
        );
    }

    #[test]
    fn discuss_attempt_marker_still_bounds_the_tail() {
        let h = wedged_grooming_card(&attempt_text(1, 1, "cargo test: 3 failed"));
        assert!(h.poll().is_none(), "an attempt marker is afkd speech");
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_claim(&c.text)));
    }

    #[test]
    fn discuss_gate_reads_nothing_when_unset() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
        assert_eq!(h.board.resolve_count(), 0);
    }

    // --- The nested-comment poll: `discuss_with` off the card list ---

    /// A groomed thread as it really reads: multi-line with a blank line and trailing
    /// spaces, CJK + an emoji + an em dash, and its own `**` markup.
    const HUMAN_ASK: &str =
        "please groom this\n\n  看起来不对 🚨 — the **bold** claim in §2 is wrong  ";

    /// One grooming board, seeded identically whether or not the board nests each card's
    /// comments into the poll's own answer, covering every `discuss_with` verdict.
    fn groomable_board(nest: bool) -> Harness {
        let h = Harness::new(discuss_cfg(alice_only()), "me");
        h.board.seed_board_member("alice", "ma");
        h.board.seed_board_member("bob", "mb");
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board.add_list("Review");
        for id in ["quiet", "fresh", "answered", "stranger", "tail"] {
            h.board
                .add_card("Up for Grabs", id, "Fix \"the\" café — 修复", "Body");
            if nest {
                h.board.nest_comments(id);
            }
        }
        h.board
            .seed_comment_by("quiet", "q-h", HUMAN_ASK, "ma", 100);
        h.board
            .seed_comment_by("quiet", "q-a", "groomed, see above", SELF_ID, 200);
        h.board
            .seed_comment_by("answered", "an-a", "groomed once", SELF_ID, 100);
        h.board
            .seed_comment_by("answered", "an-h", HUMAN_ASK, "ma", 300);
        h.board
            .seed_comment_by("stranger", "st-a", "groomed once", SELF_ID, 100);
        h.board.seed_comment_by("stranger", "st-b", "", "mb", 300);
        h.board
            .seed_comment_by("tail", "t-a", "groomed once", SELF_ID, 100);
        h.board
            .seed_comment_by("tail", "t-alice", HUMAN_ASK, "ma", 200);
        h.board
            .seed_comment_by("tail", "t-bob", "+1 from me", "mb", 300);
        h.board.set_clock(1000);
        h
    }

    /// The cards `polls` successive polls claim, in order, each claimed card's turn
    /// ended the way `finish` ends one on the grooming path — the lease released and afkd
    /// left the last speaker.
    fn claim_sequence(h: &Harness, polls: usize) -> Vec<String> {
        (0..polls)
            .filter_map(|_| {
                let unit = h.poll()?;
                h.board
                    .delete_comment(&unit.card.id, &unit.claim_id)
                    .expect("the lease releases");
                h.board.seed_comment_by(
                    &unit.card.id,
                    &format!("bs-{}", unit.card.id),
                    "afkd: groomed, nothing further from me",
                    SELF_ID,
                    4000,
                );
                Some(unit.card.id)
            })
            .collect()
    }

    /// The board calls a poll made *before* it posted its claim.
    fn calls_before_the_claim(board: &MockBoard) -> Vec<&'static str> {
        let calls = board.calls();
        match calls.iter().position(|c| *c == "post comment") {
            Some(at) => calls[..at].to_vec(),
            None => calls,
        }
    }

    /// The `discuss_with anyone` shape over a five-card list with afkd last on every card.
    fn all_quiet_board(nest: bool) -> Harness {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        h.board.add_list("Up for Grabs");
        for n in 1..=5 {
            let id = format!("card{n}");
            h.board.add_card("Up for Grabs", &id, "Fix 修复", "Body");
            h.board
                .seed_comment_by(&id, &format!("h{n}"), HUMAN_ASK, "human", 100);
            h.board
                .seed_comment_by(&id, &format!("a{n}"), "groomed", SELF_ID, 200);
            if nest {
                h.board.nest_comments(&id);
            }
        }
        h.board.set_clock(1000);
        h
    }

    #[test]
    fn a_discuss_poll_over_a_nested_list_reads_no_card_comments() {
        let nested = all_quiet_board(true);
        let plain = all_quiet_board(false);
        for board in [&nested, &plain] {
            assert!(claim_sequence(board, 1).is_empty());
        }
        assert_eq!(
            nested.board.calls(),
            [
                "board cards",
                "resolve list",
                "list cards",
                "resolve member"
            ],
        );
        assert_eq!(
            plain.board.calls(),
            [
                "board cards",
                "resolve list",
                "list cards",
                "resolve member",
                "read comments",
                "read comments",
                "read comments",
                "read comments",
                "read comments",
            ],
            "without the nesting the tail gate pays one round trip per card"
        );
    }

    #[test]
    fn a_claim_gated_scan_over_a_nested_list_reads_no_card_comments() {
        let h = all_quiet_board(true);
        for n in 1..=5 {
            let id = format!("card{n}");
            h.board
                .seed_comment_by(&id, &format!("h{n}-late"), HUMAN_ASK, "human", 300);
            h.board.seed_comment_by(
                &id,
                &format!("held{n}"),
                &claim_text("afkd::discuss"),
                SELF_ID,
                live_secs(5),
            );
        }
        assert!(claim_sequence(&h, 1).is_empty(), "every card is leased");
        assert_eq!(
            h.board.calls(),
            [
                "board cards",
                "resolve list",
                "list cards",
                "resolve member"
            ],
        );
    }

    #[test]
    fn discuss_verdicts_are_identical_nested_and_unnested() {
        let nested = claim_sequence(&groomable_board(true), 6);
        let plain = claim_sequence(&groomable_board(false), 6);
        assert_eq!(nested, plain, "the nesting must not change a verdict");
        assert_eq!(nested, ["fresh", "answered", "tail"]);
    }

    #[test]
    fn a_card_without_nested_comments_still_pays_for_the_read() {
        let h = all_quiet_board(false);
        for id in ["card1", "card3", "card4", "card5"] {
            h.board.nest_comments(id);
        }
        h.board
            .seed_comment_by("card5", "h5-late", HUMAN_ASK, "human", 300);

        assert_eq!(claim_sequence(&h, 1), ["card5"]);
        assert_eq!(
            calls_before_the_claim(&h.board),
            [
                "board cards",
                "resolve list",
                "list cards",
                "resolve member",
                "read comments"
            ],
        );

        let unnested = all_quiet_board(false);
        unnested
            .board
            .seed_comment_by("card5", "h5-late", HUMAN_ASK, "human", 300);
        assert_eq!(claim_sequence(&unnested, 1), ["card5"]);
        assert_eq!(
            calls_before_the_claim(&unnested.board)
                .iter()
                .filter(|c| **c == "read comments")
                .count(),
            5
        );
    }

    #[test]
    fn an_empty_nested_array_reads_as_first_sight_with_no_read() {
        let h = groomable_board(true);
        assert_eq!(claim_sequence(&h, 1), ["fresh"]);
        assert!(
            !calls_before_the_claim(&h.board).contains(&"read comments"),
            "{:?}",
            h.board.calls()
        );
    }

    // --- The last-speaker backstop ---

    /// A claimed unit, as a claim over `card1` with no thread would build it.
    fn claimed_unit(id: &str) -> Unit {
        claimed_unit_with_claim(id, "myclaim")
    }

    fn claimed_unit_with_claim(id: &str, claim_id: &str) -> Unit {
        let card = card(id, "T", "B");
        Unit {
            fields: fields_of(&card),
            card,
            claim_id: claim_id.into(),
            comments: vec![],
            delivered_upto: UNIX_EPOCH,
            self_author: SELF_ID.into(),
            source: None,
        }
    }

    /// The handle fields a unit built by hand over `card` carries.
    fn fields_of(card: &Card) -> CardFields {
        CardFields {
            number: 1,
            name: card.title.clone(),
            url: card.url.clone(),
            description_file: None,
            comments_file: None,
            description: card.description.clone(),
            board: "BID".into(),
            list: "Up for Grabs".into(),
            labels: card.labels.clone(),
            members: Vec::new(),
            due: None,
            due_complete: false,
            archived: false,
            created_at: 0,
            last_activity_at: 0,
        }
    }

    fn unit_of(card: Card, comments: Vec<Comment>, self_id: &str) -> Unit {
        Unit {
            fields: fields_of(&card),
            card,
            claim_id: "myclaim".into(),
            comments,
            delivered_upto: UNIX_EPOCH,
            self_author: self_id.into(),
            source: None,
        }
    }

    /// afkd's own conversational comments on a card.
    fn replies(board: &MockBoard, card: &str) -> Vec<String> {
        board
            .comments_on(card)
            .into_iter()
            .filter(|c| c.author == SELF_ID && !is_control_marker(&c.text))
            .map(|c| c.text)
            .collect()
    }

    #[test]
    fn backstop_posts_when_agent_is_silent() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);

        assert!(h.run_script(&claimed_unit("card1"), &[proceed()]).delivered);

        assert_eq!(replies(&h.board, "card1"), ["reviewed, nothing to add"]);
        assert!(
            !h.board.comments_on("card1").iter().any(|c| is_ran(&c.text)),
            "no watermark is posted on the discuss path"
        );
    }

    #[test]
    fn no_backstop_when_agent_posted_even_with_a_straggler() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let board = Arc::clone(&h.board);

        h.run(&claimed_unit("card1"), 1, |_| {
            board.seed_comment_by("card1", "agent-note", "here is my reply", SELF_ID, 500);
            // A human comment lands mid-run — a straggler the diff must not count.
            board.seed_comment_by("card1", "straggler", "another thought", "human", 501);
            proceed()
        });

        assert_eq!(replies(&h.board, "card1"), ["here is my reply"]);
    }

    #[test]
    fn backstop_text_states_outcome() {
        let clean = backstop_text(UnitOutcome::Clean, &Facts::none());
        assert!(!is_control_marker(&clean), "{clean}");
        assert_eq!(clean, "reviewed, nothing to add");
        let exhausted = backstop_text(UnitOutcome::Failed, &fault("compile failed"));
        assert!(!is_control_marker(&exhausted), "{exhausted}");
        assert_eq!(exhausted, "run did not complete: compile failed");
        // A `Failed` with no fault states the outcome with no reason.
        assert_eq!(
            backstop_text(UnitOutcome::Failed, &Facts::none()),
            "run did not complete: "
        );
        assert_eq!(
            backstop_text(UnitOutcome::Park, &Facts::none()),
            "awaiting a human reply"
        );
    }

    /// A lost race's clean-up delete is best-effort but not silent.
    #[test]
    fn a_failing_claim_clean_up_delete_is_logged() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "rival1", &claim_text("rival"), 500);
        h.board.set_clock(1000);
        h.board.fail("delete comment");

        assert!(h.poll().is_none());
        assert_eq!(
            h.diag.errs(),
            ["trello delete comment: no response (mock failure)"]
        );
        assert!(
            !has_move_to(&h.board, "In Progress"),
            "a lost race moves nothing"
        );
    }

    #[test]
    fn claim_captures_feedback_delta_on_the_unit() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "h1", "please also fix the typo", 500);
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed");
        let delta = feedback_comments(&unit.comments, &unit.self_author);
        assert_eq!(texts(&delta), ["please also fix the typo"]);
        assert!(unit.comments.iter().any(|c| is_claim(&c.text)));
        assert!(!delta.iter().any(|c| is_claim(&c.text)));
        assert_eq!(unit.delivered_upto, UNIX_EPOCH + Duration::from_secs(500));
    }

    #[test]
    fn claim_loses_to_earlier_live_claim_and_deletes_own() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "rival1", &claim_text("rival"), 500);
        h.board.set_clock(1000);

        assert!(h.poll().is_none());
        let ids: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["rival1".to_string()]);
    }

    #[test]
    fn stale_rival_claim_lets_us_win() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "rival1", &claim_text("rival"), 10);
        h.board.set_clock(10 + 7200);

        assert!(h.poll().is_some());
    }

    /// A failed re-read deletes our claim before propagating: the poll ends rather than
    /// marching down the list on a board that is not answering.
    #[test]
    fn a_failed_reread_deletes_our_claim_and_propagates() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("read comments");

        let Err(err) = h.try_claim() else {
            panic!("the re-read failure propagates");
        };
        assert_eq!(err.stage(), "read comments");
        h.board.clear_failure();
        assert!(h.board.comments_on("card1").is_empty());
    }

    // --- The live-claim intake gate ---

    /// Two source cards, both nested and both tail-open, with a live `[afkd-claim]` on
    /// the head card authored by `who`.
    fn two_cards_with_a_live_claim(cfg: BoardConfig, owner: &str, who: &str) -> Harness {
        let h = Harness::new(cfg, owner);
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        for id in ["card1", "card2"] {
            h.board
                .add_card("Up for Grabs", id, "Fix \"the\" café — 修复", "Body");
            h.board
                .seed_comment_by(id, &format!("h-{id}"), HUMAN_ASK, "human", live_secs(120));
            h.board.nest_comments(id);
        }
        h.board.seed_comment_by(
            "card1",
            "held",
            &claim_text("afkd::discuss"),
            who,
            live_secs(5),
        );
        h.board.set_clock(live_secs(0));
        h
    }

    #[test]
    fn a_live_claim_on_the_head_card_is_stepped_over() {
        let h = two_cards_with_a_live_claim(
            discuss_cfg(DiscussWith::Anyone),
            "afkd::discuss+1",
            SELF_ID,
        );
        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        let ids: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["h-card1", "held"]);
        assert!(
            !h.board
                .actions()
                .iter()
                .any(|a| matches!(a, Action::DeleteComment { .. })),
            "{:?}",
            h.board.actions()
        );
        assert_eq!(
            h.board
                .calls()
                .iter()
                .filter(|c| **c == "post comment")
                .count(),
            1,
            "one claim posted, on card2 alone"
        );
    }

    #[test]
    fn a_live_claim_is_stepped_over_with_no_discuss_gate() {
        let h = two_cards_with_a_live_claim(cfg(), "me", "rival-host");
        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        let ids: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["h-card1", "held"], "the busy card is untouched");
        assert!(!h
            .board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::DeleteComment { .. })));
        assert_eq!(h.board.resolve_count(), 0);
    }

    #[test]
    fn a_claim_past_its_lifetime_does_not_skip_the_card() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.nest_comments("card1");
        h.board.seed_comment_by(
            "card1",
            "orphan",
            &claim_text("me"),
            SELF_ID,
            live_secs(7200),
        );
        h.board.set_clock(live_secs(0));

        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn a_lost_claim_race_resumes_the_scan_at_the_next_card() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Second", "Body");
        h.board.nest_comments("card1");
        h.board.nest_comments("card2");
        h.board
            .seed_comment("card1", "rival1", &claim_text("rival"), 500);
        h.board.set_clock(1000);

        let unit = h.poll().expect("the scan resumes at the next candidate");
        assert_eq!(unit.card.id, "card2");
        let card1: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(card1, ["rival1"], "our lost claim was removed");
        assert!(h
            .board
            .comments_on("card2")
            .iter()
            .any(|c| c.id == unit.claim_id && is_claim(&c.text)));
    }

    #[test]
    fn a_card_only_in_the_in_progress_list_is_never_picked_up() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board.add_card("In Progress", "card1", "T", "B");
        h.board.set_clock(1000);

        assert!(h.poll().is_none());
        assert!(h.board.comments_on("card1").is_empty());
    }

    // --- Attempts and the finish ---

    fn deleted(board: &MockBoard, comment: &str) -> bool {
        board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::DeleteComment { comment: c, .. } if c == comment))
    }

    #[test]
    fn attempts_stop_on_first_clean_and_post_markers_on_fault() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let mut script = [fault("boom"), proceed(), proceed()].into_iter();

        let run = h.run(&claimed_unit("card1"), 3, |_| script.next().unwrap());

        assert_eq!(run.runs, 2);
        let markers: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| c.text.starts_with(ATTEMPT_MARKER))
            .map(|c| c.text)
            .collect();
        assert_eq!(markers, ["[afkd-attempt] 1/3: boom"]);
        assert!(deleted(&h.board, "myclaim"));
    }

    #[test]
    fn all_attempts_failing_finishes_failed_and_releases_lease() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);

        let run = h.run_script(&claimed_unit("card1"), &[fault("a"), fault("b")]);

        assert_eq!((run.runs, run.outcome), (2, UnitOutcome::Failed));
        assert!(
            !h.board
                .actions()
                .iter()
                .any(|a| matches!(a, Action::Move { .. } | Action::AddLabel { .. })),
            "a finish moves and labels nothing: the slots are afkd's"
        );
        assert!(deleted(&h.board, "myclaim"));
        let markers: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| c.text.starts_with(ATTEMPT_MARKER))
            .map(|c| c.text)
            .collect();
        assert_eq!(markers, ["[afkd-attempt] 1/2: a", "[afkd-attempt] 2/2: b"]);
    }

    #[test]
    fn run_unit_posts_ran_marker_on_release() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);

        h.run_script(&claimed_unit("card1"), &[proceed()]);

        let comments = h.board.comments_on("card1");
        assert!(comments.iter().any(|c| is_ran(&c.text)));
        assert!(!comments.iter().any(|c| c.id == "myclaim"));
        assert!(comments.iter().any(|c| ran_upto(&c.text).is_some()));
    }

    fn prior_ran(id: &str, upto: u64) -> Comment {
        Comment {
            id: id.into(),
            text: ran_text("me", UNIX_EPOCH + Duration::from_secs(upto)),
            author: SELF_ID.into(),
            author_name: SELF_ID.into(),
            posted_at: UNIX_EPOCH + Duration::from_secs(upto),
            renewed_at: UNIX_EPOCH + Duration::from_secs(upto),
        }
    }

    #[test]
    fn run_unit_keeps_single_ran_marker() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let (prior0, prior1) = (prior_ran("ran-old0", 10), prior_ran("ran-old1", 20));
        h.board.seed_comment("card1", &prior0.id, &prior0.text, 10);
        h.board.seed_comment("card1", &prior1.id, &prior1.text, 20);
        let mut unit = claimed_unit("card1");
        unit.comments = vec![prior0, prior1];
        unit.delivered_upto = UNIX_EPOCH + Duration::from_secs(20);

        h.run_script(&unit, &[proceed()]);

        let comments = h.board.comments_on("card1");
        let survivors: Vec<Comment> = comments
            .iter()
            .filter(|c| is_ran(&c.text))
            .cloned()
            .collect();
        assert_eq!(survivors.len(), 1);
        assert!(!comments
            .iter()
            .any(|c| c.id == "ran-old0" || c.id == "ran-old1"));
        assert_eq!(ran_upto(&survivors[0].text), Some(unit.delivered_upto));
        assert_eq!(watermark_of(&survivors), Some(unit.delivered_upto));
    }

    #[test]
    fn ran_marker_prune_failure_leaves_boundary_correct() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let prior = prior_ran("ran-old0", 10);
        h.board.seed_comment("card1", &prior.id, &prior.text, 10);
        let mut unit = claimed_unit("card1");
        unit.comments = vec![prior];
        unit.delivered_upto = UNIX_EPOCH + Duration::from_secs(20);
        h.board.fail("delete comment");

        h.run_script(&unit, &[proceed()]);

        let comments = h.board.comments_on("card1");
        assert!(comments.iter().filter(|c| is_ran(&c.text)).count() >= 2);
        assert_eq!(watermark_of(&comments), Some(unit.delivered_upto));
    }

    // --- The unit as it crosses the wire ---

    /// The unit the built-in's spine would have run, field for field: the name, the
    /// journal key (the card's own) and the thread are three distinct reads of one card, the
    /// env carries
    /// the credentials and the card id the skill reads, `seen` is the claim-read thread,
    /// and the brief is the only file, unframed.
    #[test]
    fn a_units_name_key_and_thread_are_three_distinct_reads_of_one_card() {
        let h = Harness::new(cfg(), "me");
        let card = Card {
            id: "6a4dd5de1234abcd5678ef90".into(),
            short_link: "1Rk/el ydw 修 🚨".into(),
            ..card("ignored", "Fix", "do x")
        };
        let unit = unit_of(
            card,
            vec![comment("h1", "also handle empty input", 100)],
            SELF_ID,
        );
        let wire = h.units.wire_unit(&unit, &[]);

        // One `-` per unsafe CHAR, so the wide glyph and the emoji each fold to one.
        assert_eq!(wire.id, "1Rk-el-ydw----");
        assert_eq!(wire.key, "trello:6a4dd5de1234abcd5678ef90");
        assert_eq!(wire.fields, unit.fields);
        assert_eq!(wire.thread, "1Rk/el ydw 修 🚨");
        assert_ne!(wire.id, wire.thread);
        assert_ne!(wire.key, wire.thread);
        assert!(!wire.id.contains("6a4dd5de"));
        assert_eq!(wire.seen, ["h1"]);
        assert_eq!(wire.me, SELF_ID);
        assert_eq!(
            wire.env,
            BTreeMap::from([
                ("TRELLO_API_KEY".to_string(), "k".to_string()),
                ("TRELLO_BOARD_ID".to_string(), "BID".to_string()),
                (
                    "TRELLO_CARD_ID".to_string(),
                    "6a4dd5de1234abcd5678ef90".to_string()
                ),
                ("TRELLO_TOKEN".to_string(), "t".to_string()),
            ])
        );
        assert_eq!(
            wire.files,
            [WireFile::text(
                "task/README.md",
                "Fix\n\ndo x\n\n## New comments\n\n**Dana Rivera:** also handle empty input\n"
            )]
        );
    }

    /// The thread keys one conversation across every claim of a card — two claims of one
    /// card, one key, one thread — and separates one card from another by both.
    #[test]
    fn the_thread_is_stable_per_card_and_distinct_across_cards() {
        let h = Harness::new(cfg(), "me");
        let first = h
            .units
            .wire_unit(&claimed_unit_with_claim("card1", "c1"), &[]);
        let again = h
            .units
            .wire_unit(&claimed_unit_with_claim("card1", "c2"), &[]);
        let other = h
            .units
            .wire_unit(&claimed_unit_with_claim("card2", "c1"), &[]);
        assert_eq!(first.thread, "sl-card1");
        assert_eq!(again.thread, first.thread);
        assert_eq!(
            again.key, first.key,
            "the key is the card's, not the claim's"
        );
        assert_eq!(other.thread, "sl-card2");
        assert_ne!(other.key, first.key);
    }

    /// Driven through the real claim path: two board members with distinct member ids
    /// and display names comment on a card, and the brief names each of them — never the
    /// raw member id, and never afkd's own display name.
    #[test]
    fn the_brief_names_each_commenter_and_leaks_no_member_id() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.seed_comment_named(
            "card1",
            "h1",
            "this breaks the retry path when the token expires:\n\n```\nGET /v1 401\n```\n  ",
            "5f4d1c2b9a0000000000aa01",
            "Alice Smith",
            400,
        );
        h.board.seed_comment_named(
            "card1",
            "self1",
            "q2 restated, plainly: which of the two boundaries wins?\n\n- the watermark\n- the last reply\n",
            SELF_ID,
            "Robin Vale",
            450,
        );
        h.board.seed_comment_named(
            "card1",
            "h2",
            "disagree — 陳's patch already handles that 🙂",
            "5f4d1c2b9a0000000000bb02",
            "Bob Jones",
            500,
        );
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed");
        let brief = text_of(&h.units.wire_unit(&unit, &[]).files[0]).to_string();
        let brief = &brief;
        assert_eq!(
            brief,
            "Title\n\nBody\n\n## Earlier conversation\n\
             \n**Alice Smith:** this breaks the retry path when the token expires:\
             \n\n```\nGET /v1 401\n```\n\
             \n**afkd:** q2 restated, plainly: which of the two boundaries wins?\
             \n\n- the watermark\n- the last reply\n\
             \n\n## New comments\n\
             \n**Bob Jones:** disagree — 陳's patch already handles that 🙂\n"
        );
        assert!(!brief.contains("**human:**"), "{brief}");
        assert!(!brief.contains("5f4d1c2b9a"), "no raw member id: {brief}");
        assert!(!brief.contains("Robin Vale"), "afkd is not named: {brief}");
        assert!(unit
            .comments
            .iter()
            .any(|c| c.author == "5f4d1c2b9a0000000000aa01"));
    }

    #[test]
    fn classify_parks_on_the_marker_and_otherwise_keeps_afkds_verdict() {
        let scratch = TempDir::new("classify");
        for verdict in [UnitOutcome::Clean, UnitOutcome::Failed, UnitOutcome::Park] {
            assert_eq!(TrelloUnits::classify(scratch.path(), verdict), verdict);
        }
        std::fs::write(scratch.path().join(PARK_FILE), b"").unwrap();
        for verdict in [UnitOutcome::Clean, UnitOutcome::Failed] {
            assert_eq!(
                TrelloUnits::classify(scratch.path(), verdict),
                UnitOutcome::Park
            );
        }
        // A directory of that name is no marker.
        let dir = TempDir::new("classify-dir");
        std::fs::create_dir(dir.path().join(PARK_FILE)).unwrap();
        assert_eq!(
            TrelloUnits::classify(dir.path(), UnitOutcome::Clean),
            UnitOutcome::Clean
        );
    }

    /// A comment of the kind's own, once: it lands, and `post_note` says so by answering
    /// `true` and saying nothing.
    #[test]
    fn a_note_the_board_takes_lands_once_in_silence() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        let card = card("card1", "T", "B");
        assert!(h
            .units
            .post_note(&card, "[afkd-attempt] 1/2: boom", &h.diag));
        assert_eq!(
            texts(&h.board.comments_on("card1")),
            ["[afkd-attempt] 1/2: boom"]
        );
        assert!(h.diag.errs().is_empty() && h.diag.narrated().is_empty());
    }

    /// A note the board does not take is said in one line naming the card and the quoted
    /// comment, and lost: `post_note` answers `false`, makes one request, and the board
    /// coming back changes nothing — whether it was out of reach, refused it, or answered
    /// what the plugin could not read.
    #[test]
    fn a_note_the_board_refuses_is_logged_as_lost_and_never_retried() {
        let note = "[afkd-attempt] 1/2: cargo test: 3 failed\n\nsee run.log";
        let named = "card \"T\" (sl-card1)";
        let quoted_note = "\"[afkd-attempt] 1/2: cargo test: 3 failed…\"";
        for (arm, line) in [
            (
                (|b: &MockBoard| b.go_down()) as fn(&MockBoard),
                format!(
                    "{named}: the comment {quoted_note} is lost — trello post comment: no \
                     response (mock failure)"
                ),
            ),
            (
                |b: &MockBoard| b.fail_status("post comment", 400),
                format!(
                    "{named}: the comment {quoted_note} is lost — trello post comment: board \
                     returned status 400"
                ),
            ),
            (
                |b: &MockBoard| b.fail_status("post comment", 503),
                format!(
                    "{named}: the comment {quoted_note} is lost — trello post comment: board \
                     returned status 503"
                ),
            ),
            (
                |b: &MockBoard| b.fail_decode("post comment"),
                format!(
                    "trello answered {named} with a reply the plugin could not read; the comment \
                     {quoted_note} may or may not have landed — trello post comment: \
                     undecodable response (mock failure)"
                ),
            ),
        ] {
            let h = Harness::new(cfg(), "me");
            seed_source_card(&h.board, "card1");
            arm(&h.board);
            assert!(!h.units.post_note(&card("card1", "T", "B"), note, &h.diag));
            assert_eq!(h.diag.errs(), [line]);
            assert!(h.diag.narrated().is_empty());

            h.board.clear_failure();
            h.clock.advance(Duration::from_secs(3600));
            assert_eq!(h.board.calls(), ["post comment"], "one try and no more");
            assert!(h.board.comments_on("card1").is_empty(), "never retried");
        }
    }

    /// The attempt note fits Trello's comment limit whatever the reason: a long one is cut
    /// on a character boundary, measured as Trello measures, and says so; a short one is
    /// left whole.
    #[test]
    fn attempt_text_is_cut_to_trellos_comment_limit() {
        let reason = "cargo test: 修复 the retry 🚨 storm\n\n```\npanicked at src/a.rs:1\n```\n"
            .repeat(1_000);
        assert!(reason.chars().count() > 40_000);
        let text = attempt_text(2, 2, &reason);
        assert!(text.encode_utf16().count() <= COMMENT_MAX);
        assert!(
            text.encode_utf16().count() > COMMENT_MAX - 2,
            "cut no shorter than it must"
        );
        assert!(text.starts_with("[afkd-attempt] 2/2: cargo test: 修复"));
        assert!(text.ends_with(CUT_MARK), "{}", &text[text.len() - 60..]);
        let kept = &text["[afkd-attempt] 2/2: ".len()..text.len() - CUT_MARK.len()];
        assert!(
            reason.starts_with(kept),
            "a prefix of the reason, whole characters"
        );

        let short = "run_cmd `make test` failed: 2\n\n修复 🚨";
        assert_eq!(
            attempt_text(1, 2, short),
            format!("[afkd-attempt] 1/2: {short}")
        );
    }

    /// An attempt note the board cannot take is said lost, naming the card, and never
    /// retried: the board coming back leaves the card without it, and the next attempt's
    /// note lands as any other.
    #[test]
    fn an_attempt_note_the_board_cannot_take_is_lost_and_the_next_one_lands() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        let unit = claimed_unit("card1");
        h.board.go_down();
        h.units
            .attempt_failed(&unit, 1, 2, Some("the network went away"), &h.diag);
        assert_eq!(
            h.diag.errs(),
            [
                "card \"T\" (sl-card1): the comment \"[afkd-attempt] 1/2: the network went away\" \
                 is lost — trello post comment: no response (mock failure)"
            ]
        );
        h.board.clear_failure();
        h.clock.advance(Duration::from_secs(3600));
        assert!(h.board.comments_on("card1").is_empty(), "never retried");

        h.units.attempt_failed(&unit, 2, 2, Some("again"), &h.diag);
        assert_eq!(
            texts(&h.board.comments_on("card1")),
            ["[afkd-attempt] 2/2: again"]
        );
        assert_eq!(h.diag.errs().len(), 1, "and nothing more is said");
    }

    /// A discuss service's backstop the board will not take is lost the same way: said once,
    /// and the finish carries on to release the claim.
    #[test]
    fn a_backstop_the_board_cannot_take_is_lost_and_the_finish_still_releases() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        h.board.fail_post_matching("reviewed, nothing to add");

        assert!(h.run_script(&claimed_unit("card1"), &[proceed()]).delivered);

        assert_eq!(
            h.diag.errs(),
            [
                "card \"T\" (sl-card1): the comment \"reviewed, nothing to add\" is lost — \
                 trello post comment: no response (mock failure)"
            ]
        );
        assert!(replies(&h.board, "card1").is_empty());
        assert!(deleted(&h.board, "myclaim"), "the claim is released");
        h.board.clear_failure();
        h.clock.advance(Duration::from_secs(3600));
        assert!(replies(&h.board, "card1").is_empty(), "never retried");
    }

    /// A watermark the board will not take is lost, and so prunes nothing: the earlier
    /// `[afkd-ran]` comments stay, since the newest of them is the boundary the next run
    /// reads. The finish is still delivered.
    #[test]
    fn a_lost_watermark_prunes_nothing() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let prior = prior_ran("ran-old0", 10);
        h.board.seed_comment("card1", &prior.id, &prior.text, 10);
        let mut unit = claimed_unit("card1");
        unit.comments = vec![prior.clone()];
        unit.delivered_upto = UNIX_EPOCH + Duration::from_secs(20);
        h.board.fail_post_matching("[afkd-ran]");

        assert!(h.run_script(&unit, &[proceed()]).delivered);

        let lost = h.diag.errs();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert!(
            lost[0].starts_with(
                "card \"T\" (sl-card1): the comment \"[afkd-ran] owner=me upto=20\" is lost — "
            ),
            "{}",
            lost[0]
        );
        assert!(!deleted(&h.board, "ran-old0"), "the prior watermark stays");
        let ran: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| is_ran(&c.text))
            .map(|c| c.id)
            .collect();
        assert_eq!(ran, ["ran-old0"], "no new watermark, and the old one kept");
        assert_eq!(
            watermark_of(&h.board.comments_on("card1")),
            Some(UNIX_EPOCH + Duration::from_secs(10)),
            "the next run still measures from the older boundary"
        );
        assert!(deleted(&h.board, "myclaim"), "the claim is released");
    }

    /// afkd sends `attempt_failed` with the fault's sentence; with none there is nothing
    /// to mark, as the built-in returned early on a non-fault signal.
    #[test]
    fn attempt_failed_without_a_reason_posts_nothing() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.units
            .attempt_failed(&claimed_unit("card1"), 1, 2, None, &h.diag);
        assert!(h.board.calls().is_empty());
        h.units.attempt_failed(
            &claimed_unit("card1"),
            2,
            2,
            Some("run_cmd `make test` failed: 2\n\n修复 🚨"),
            &h.diag,
        );
        assert_eq!(
            texts(&h.board.comments_on("card1")),
            ["[afkd-attempt] 2/2: run_cmd `make test` failed: 2\n\n修复 🚨"]
        );
    }

    // --- Error swallowing + the poll loop ---

    #[test]
    fn a_poll_board_error_is_swallowed_and_diagnosed_once() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);
        h.board.fail("list cards");
        assert!(h.poll().is_none());
        assert_eq!(
            h.diag.errs(),
            ["trello list cards: no response (mock failure)"]
        );
        assert!(h.diag.narrated().is_empty());
        h.board.clear_failure();
        assert!(h.poll().is_some());
    }

    #[test]
    fn a_clean_completion_lets_the_next_card_be_claimed() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Title", "Body");
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed card1");
        move_card_to(&h.board, "card1", "In Progress");
        assert_eq!(unit.card.id, "card1");
        h.run_script(&unit, &[proceed()]);
        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    #[test]
    fn a_wind_down_board_error_is_diagnosed_and_the_next_card_is_claimed() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.add_card("Up for Grabs", "card2", "Title", "Body");
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed card1");
        move_card_to(&h.board, "card1", "In Progress");
        h.board.fail("delete comment");
        h.run_script(&unit, &[proceed()]);
        h.board.clear_failure();
        assert_eq!(h.poll_claim().as_deref(), Some("card2"));
        assert_eq!(
            h.diag.errs(),
            ["trello delete comment: no response (mock failure)"]
        );
    }

    #[test]
    fn one_beat_claims_runs_and_finishes_one_card_end_to_end() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        assert_eq!(h.beat(1, |_| proceed()), None, "delivered, nothing held");
        assert!(deleted(&h.board, "c1000"));
        assert!(h.board.comments_on("card1").iter().any(|c| is_ran(&c.text)));
        assert!(
            !h.board
                .actions()
                .iter()
                .any(|a| matches!(a, Action::Move { .. })),
            "the kind moves nothing: the slots are afkd's"
        );
    }

    /// A sole claim always wins, and adding strictly-later claims never turns a win into
    /// a loss — driven through [`claim_markers`], the exact mapping the claim feeds the
    /// decision. The built-in's proptest, as a deterministic sweep over every vector of
    /// up to five later offsets drawn from a spread that covers both edges of the
    /// lifetime.
    #[test]
    fn later_claims_never_unseat_us() {
        const OFFSETS: [u64; 6] = [1, 2, 59, 1800, 3599, 3600];
        let base = 10_000u64;
        let mut vectors: Vec<Vec<u64>> = vec![vec![]];
        for _ in 0..5 {
            let longer: Vec<Vec<u64>> = vectors
                .iter()
                .filter(|v| v.len() == vectors.last().map_or(0, Vec::len))
                .flat_map(|v| {
                    OFFSETS.iter().map(move |dt| {
                        let mut next = v.clone();
                        next.push(*dt);
                        next
                    })
                })
                .collect();
            vectors.extend(longer);
        }
        assert_eq!(vectors.len(), 1 + 6 + 36 + 216 + 1296 + 7776);
        for laters in &vectors {
            let mut comments = vec![comment("mine", &claim_text("me"), base)];
            for (i, dt) in laters.iter().enumerate() {
                comments.push(comment(&format!("r{i}"), &claim_text("rival"), base + dt));
            }
            assert!(
                won_claim(&claim_markers(&comments), "mine", CLAIM_LIFETIME),
                "{laters:?}"
            );
        }
    }

    // --- The kind's own lines ---

    /// The card the narration tests render: the delimiter a success line wraps a title
    /// in, wide CJK, an emoji and an em dash.
    const NARRATED_TITLE: &str = "Fix \"the\" café — 修复 🚨 déjà vu";

    fn narrated_card(title: &str) -> Card {
        card("card1", title, "B")
    }

    #[test]
    fn a_won_claim_logs_a_friendly_line() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.set_clock(1000);

        h.poll().expect("claimed");
        assert_eq!(
            h.diag.narrated(),
            [format!("{ACTION_TAG} claimed card \"Title\"")]
        );
        assert!(h.diag.errs().is_empty());
    }

    #[test]
    fn releasing_the_lease_logs_a_friendly_line() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);
        let unit = unit_of(card("card1", "Ship it", "B"), vec![], SELF_ID);

        h.run_script(&unit, &[proceed()]);

        assert_eq!(
            h.diag.narrated(),
            [format!("{ACTION_TAG} released claim on card \"Ship it\"")]
        );
        assert!(h.diag.errs().is_empty());
    }

    // --- The clarification gate: park the card, badge it, re-arm on a reply ---

    /// The agent's question, as the skill's `ask.py` posts it — multi-paragraph, fenced,
    /// non-ASCII, with the trailing whitespace the brief trims.
    const PARK_QUESTION: &str = "I can't build this confidently — the card reads two ways:\n\n\
         1. `claim_from` names the **list** a card is claimed from, or\n\
         2. it names the label 名前 the card must carry\n\n\
         ```afk\ndevelop :: service(trello) { claim_from \"Up for Grabs\" }\n```\n\n\
         which did you mean? 🙏   ";

    /// The human's answer, posted after afkd's last word — the comment that re-arms a
    /// badged card.
    const PARK_REPLY: &str = "reading 1 — the **list**. 看 gallery/06:\n\n\
         ```conf\nclaim_from \"Up for Grabs\"\n```\n\n\
         drop the label idea entirely.  ";

    /// The realistic service shape: its `on_claim` moves the card into `In Progress`, out of
    /// every `claim_from` list, so only the parked sweep finds it again. Run with two
    /// attempts.
    fn park_cfg() -> BoardConfig {
        cfg()
    }

    /// One poll, and on a win what the service's `on_claim` slot does with the card: put it
    /// in `In Progress`.
    fn poll_in_progress(h: &Harness) -> Option<Unit> {
        let unit = h.poll()?;
        move_card_to(&h.board, &unit.card.id, "In Progress");
        Some(unit)
    }

    /// One card in `claim_from` with a human's opening comment, a second card queued
    /// behind it, and the `Backlog` list a failed run would be sent to.
    fn seed_park_board(board: &MockBoard) {
        seed_source_card(board, "card1");
        board.add_list("Backlog");
        board.add_card("Up for Grabs", "queued", "Next up", "Body");
        board.seed_comment_named(
            "card1",
            "h0",
            "the retry backoff is wrong — see the header",
            "mem-otto",
            "Otto Ek",
            100,
        );
        board.set_clock(1000);
    }

    /// One beat in which `card1`'s agent asks and parks: the journal key a `held` finish
    /// leaves, if any.
    fn park_beat(h: &Harness) -> Option<String> {
        let unit = poll_in_progress(h)?;
        let run = h.run(&unit, 2, ask(&h.board, "card1", fault("parked")));
        (!run.delivered).then(|| unit.key())
    }

    fn is_badged(board: &MockBoard, card: &str) -> bool {
        board
            .read_card(card)
            .unwrap()
            .is_some_and(|c| c.labels.iter().any(|l| l == AWAITING_LABEL))
    }

    #[test]
    fn a_park_marker_parks_the_card_whatever_signal_ended_the_run() {
        // `classify` reads the marker BEFORE the signal, so an ask that ends in `fail`,
        // in `break`, or cleanly parks alike.
        for facts in [fault("parked: awaiting a human reply"), broke(), proceed()] {
            let h = Harness::new(park_cfg(), "me");
            seed_park_board(&h.board);
            let unit = poll_in_progress(&h).expect("claimed");
            let run = h.run(&unit, 2, ask(&h.board, "card1", facts.clone()));

            assert_eq!(run.runs, 1, "a park is terminal: {facts:?}");
            assert_eq!(run.outcome, UnitOutcome::Park);
            assert!(run.delivered);
            let comments = h.board.comments_on("card1");
            assert!(
                !comments.iter().any(|c| c.text.starts_with(ATTEMPT_MARKER)),
                "a park is not a failed attempt: {comments:?}"
            );
            assert!(comments.iter().all(|c| !is_claim(&c.text)), "released");
            assert!(comments.iter().any(|c| c.text == PARK_QUESTION));
            let acts = h.board.actions();
            assert!(acts.iter().any(
                |a| matches!(a, Action::AddLabel { card, label } if card == "card1" && label == AWAITING_LABEL)
            ));
            assert!(!acts
                .iter()
                .any(|a| matches!(a, Action::AddLabel { label, .. } if label == "Problem")));
            assert!(
                !acts.iter().any(|a| matches!(a, Action::Move { .. })),
                "the card does not move on a park"
            );
            assert!(is_badged(&h.board, "card1"));
            assert!(h.diag.narrated().contains(&format!(
                "{ACTION_TAG} parked card \"Title\" awaiting a reply (label \"{AWAITING_LABEL}\")"
            )));
        }
    }

    #[test]
    fn a_parked_card_is_re_armed_by_a_reply_ahead_of_claim_from() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        assert_eq!(park_beat(&h), None);
        assert!(is_badged(&h.board, "card1"));

        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);

        let before = h.board.calls().len();
        let unit = h
            .try_claim()
            .expect("no fault")
            .expect("the answered card is claimed");
        assert_eq!(unit.card.id, "card1", "ahead of the head of claim_from");
        // A lone `claim_from` resolves nothing in the sweep, and keys the card by default.
        assert!(
            !h.board.calls()[before..].contains(&"resolve list"),
            "{:?}",
            h.board.calls()
        );
        assert_eq!(unit.source, None);
        assert!(h.board.actions().iter().any(
            |a| matches!(a, Action::RemoveLabel { card, label } if card == "card1" && label == AWAITING_LABEL)
        ));
        assert!(!is_badged(&h.board, "card1"));

        let brief = text_of(&h.units.wire_unit(&unit, &[]).files[0]).to_string();
        let (earlier, new) = brief
            .split_once("## New comments")
            .expect("the brief has a new-comments section");
        assert!(
            new.contains("**Otto Ek:** reading 1 — the **list**. 看 gallery/06:"),
            "{new}"
        );
        assert!(new.contains("drop the label idea entirely."), "{new}");
        assert!(!new.contains("which did you mean?"), "{new}");
        assert!(
            earlier.contains("**afkd:** I can't build this confidently"),
            "{earlier}"
        );
    }

    #[test]
    fn a_resumed_parked_card_is_an_ordinary_fresh_claim() {
        // A re-armed card starts over: both attempts of its budget run, each marked.
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        park_beat(&h);
        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        let unit = h.poll().expect("claimed");

        let run = h.run_script(
            &unit,
            &[fault("cargo test: 3 failed"), fault("cargo test: 1 failed")],
        );
        assert_eq!(run.runs, 2, "the resumed card gets both attempts");
        let marks: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| c.text.starts_with(ATTEMPT_MARKER))
            .map(|c| c.text)
            .collect();
        assert_eq!(
            marks,
            [
                "[afkd-attempt] 1/2: cargo test: 3 failed",
                "[afkd-attempt] 2/2: cargo test: 1 failed"
            ]
        );
    }

    #[test]
    fn a_discuss_service_re_arms_a_parked_card_from_its_own_last_word() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_park_board(&h.board);
        park_beat(&h);
        assert!(!h.board.comments_on("card1").iter().any(|c| is_ran(&c.text)));
        assert!(is_badged(&h.board, "card1"));

        for _ in 0..2 {
            assert!(
                poll_in_progress(&h).is_none_or(|u| u.card.id != "card1"),
                "an unanswered parked card is not re-claimed"
            );
        }

        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 3000);
        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn a_silent_parked_discuss_turn_backstops_awaiting_a_reply() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text("me"), 1);

        // Parks without posting anything: the marker alone.
        h.run(&claimed_unit("card1"), 1, |scratch| {
            std::fs::write(scratch.join(PARK_FILE), b"").unwrap();
            fault("parked")
        });

        let comments = h.board.comments_on("card1");
        assert_eq!(replies(&h.board, "card1"), ["awaiting a human reply"]);
        assert_eq!(
            comments
                .iter()
                .filter_map(|c| park_service(&c.text))
                .collect::<Vec<_>>(),
            [TEST_SERVICE],
        );
        let backstop_at = comments
            .iter()
            .position(|c| c.text == "awaiting a human reply")
            .expect("the backstop is on the card");
        let marker_at = comments
            .iter()
            .position(|c| is_park(&c.text))
            .expect("the marker is on the card");
        assert!(
            backstop_at < marker_at,
            "the marker is posted after the backstop"
        );
    }

    // --- A card built once, then discussed: afkd's last word bounds the delta ---

    /// The human half of the three exchanges afkd has already answered: a one-line ask, a
    /// fenced multi-line comment, and a terse nudge.
    const ANSWERED: [&str; 3] = [
        "upload the pictures and sort them.",
        "the photos are in `~/Pictures/inventory/` — 214 of them.\n\n\
         ```sh\nls -la\n```\n\ndoes that work? 🚗",
        "well?",
    ];

    /// afkd's answers to [`ANSWERED`]; the last is the question it parks on.
    const REPLIES: [&str; 3] = [
        "The upload failed: the bucket answered `403 Forbidden`.\nI need a fresh key.",
        "Restored `dump.sql` into the local `inventory` database — 214 rows in `photos`.",
        PARK_QUESTION,
    ];

    /// A human comment posted after afkd's last word, wide and non-ASCII.
    const FRESH: &str = "the key is in the vault — 「inventory-s3」 🔑\ntry it again.";

    /// Seed `card`'s thread as a develop run once left it and a discuss service then
    /// answered it: Otto's opening ask, the build's `[afkd-ran]` watermark stamped
    /// `upto`, then each of [`ANSWERED`] followed by afkd's [`REPLIES`] — the last of
    /// them at 510, afkd's newest word.
    fn seed_built_then_answered(board: &MockBoard, card: &str, upto: u64) {
        board.seed_comment_named(
            card,
            "h0",
            "make jam of the berries",
            "mem-otto",
            "Otto Ek",
            100,
        );
        board.seed_comment_by(
            card,
            "ran",
            &ran_text("afkd-1", UNIX_EPOCH + Duration::from_secs(upto)),
            SELF_ID,
            210,
        );
        for (n, (ask, reply)) in ANSWERED.iter().zip(REPLIES).enumerate() {
            let at = 300 + 100 * n as u64;
            board.seed_comment_named(card, &format!("h{}", n + 1), ask, "mem-otto", "Otto Ek", at);
            board.seed_comment_by(card, &format!("a{}", n + 1), reply, SELF_ID, at + 10);
        }
    }

    /// A card built once, every human comment since answered, then parked on afkd's
    /// question — badged in `In Progress` with its `[afkd-park]` marker — and an ordinary
    /// card at the head of `claim_from`.
    fn built_then_parked(h: &Harness, upto: u64) {
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("In Progress", "parked", "Upload the photos", "Body");
        h.board
            .add_card("Up for Grabs", "queued", "Next up", "Body");
        seed_built_then_answered(&h.board, "parked", upto);
        h.board
            .seed_comment_by("parked", "park", &park_text(TEST_SERVICE), SELF_ID, 520);
        h.board.seed_card_label("parked", AWAITING_LABEL);
        h.board.set_clock(1000);
    }

    /// The parked sweep leaves a card built once alone while every human comment on it
    /// is answered, whatever its watermark says, and re-claims it on the next reply —
    /// whose brief holds that reply alone as new.
    fn assert_rearms_only_on_a_new_reply(upto: u64) {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        built_then_parked(&h, upto);

        for _ in 0..2 {
            assert!(
                h.poll().is_none_or(|u| u.card.id != "parked"),
                "answered comments do not re-arm a card watermarked upto={upto}"
            );
        }
        assert!(is_badged(&h.board, "parked"));
        assert!(h
            .board
            .comments_on("parked")
            .iter()
            .any(|c| park_service(&c.text) == Some(TEST_SERVICE)));

        h.board
            .seed_comment_named("parked", "fresh", FRESH, "mem-otto", "Otto Ek", 2000);
        let unit = h.poll().expect("the reply re-arms the card");
        assert_eq!(unit.card.id, "parked");
        assert!(!is_badged(&h.board, "parked"));

        let brief = text_of(&h.units.wire_unit(&unit, &[]).files[0]).to_string();
        let (earlier, new) = brief
            .split_once("## New comments")
            .expect("the brief has a new-comments section");
        assert_eq!(new, format!("\n\n**Otto Ek:** {FRESH}\n"), "upto={upto}");
        for ask in ANSWERED {
            assert!(
                earlier.contains(&format!("**Otto Ek:** {ask}")),
                "{earlier}"
            );
        }
        assert!(
            earlier.contains(&format!("**afkd:** {}", PARK_QUESTION.trim())),
            "{earlier}"
        );
    }

    #[test]
    fn a_card_built_once_is_not_re_armed_by_comments_afkd_already_answered() {
        // The build delivered nothing, so it stamped `upto=0`.
        assert_rearms_only_on_a_new_reply(0);
    }

    #[test]
    fn a_real_watermark_older_than_the_discuss_replies_does_not_re_arm_either() {
        // Newer than the opening ask, older than every exchange afkd answered.
        assert_rearms_only_on_a_new_reply(250);
    }

    #[test]
    fn a_run_that_delivered_nothing_stamps_afkds_last_word_not_the_epoch() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment_named("card1", "h0", "do it over", "mem-otto", "Otto Ek", 100);
        h.board
            .seed_comment_by("card1", "redo", "redo.", SELF_ID, 150);
        h.board.set_clock(1000);

        let unit = h.poll().expect("claimed");
        let last_word = UNIX_EPOCH + Duration::from_secs(150);
        assert!(feedback_comments(&unit.comments, SELF_ID).is_empty());
        assert_eq!(unit.delivered_upto, last_word);

        h.run(&unit, 1, |_| proceed());
        let stamped: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| is_ran(&c.text))
            .map(|c| c.text)
            .collect();
        assert_eq!(stamped, [ran_text("me", last_word)]);
        assert_eq!(ran_upto(&stamped[0]), Some(last_word));
    }

    #[test]
    fn a_discuss_brief_on_a_built_card_lists_as_new_only_what_followed_afkds_last_word() {
        let h = Harness::new(discuss_cfg(DiscussWith::Anyone), "me");
        seed_source_card(&h.board, "card1");
        seed_built_then_answered(&h.board, "card1", 0);
        h.board
            .seed_comment_named("card1", "fresh", FRESH, "mem-otto", "Otto Ek", 600);
        h.board.set_clock(1000);

        assert_eq!(
            texts(&feedback_comments(&h.board.comments_on("card1"), SELF_ID)),
            [FRESH]
        );

        let unit = h.poll().expect("the tail passes: a human spoke last");
        let brief = text_of(&h.units.wire_unit(&unit, &[]).files[0]).to_string();
        let (earlier, new) = brief
            .split_once("## New comments")
            .expect("the brief has a new-comments section");
        assert_eq!(new, format!("\n\n**Otto Ek:** {FRESH}\n"));
        let earlier = earlier
            .split_once("## Earlier conversation")
            .expect("the answered exchanges are earlier")
            .1;
        for ask in ANSWERED {
            assert!(
                earlier.contains(&format!("**Otto Ek:** {ask}")),
                "{earlier}"
            );
        }
        for reply in REPLIES {
            assert!(
                earlier.contains(&format!("**afkd:** {}", reply.trim())),
                "{earlier}"
            );
        }
        assert!(!brief.contains("[afkd-"), "no control marker: {brief}");
    }

    // --- The parked scan: what it reads, what it skips, what it costs ---

    /// A board with one badged card parked in `In Progress` and one ordinary card at the
    /// head of `claim_from`; `marker` is posted as afkd's own comment between the
    /// watermark and the human's reply, and `reply` adds the answer.
    fn parked_board_owned_by(h: &Harness, reply: bool, marker: Option<&str>) {
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("In Progress", "parked", "Fix the retry backoff", "Body");
        h.board.seed_card_label("parked", AWAITING_LABEL);
        h.board
            .add_card("Up for Grabs", "queued", "Next up", "Body");
        h.board.seed_comment_named(
            "parked",
            "h0",
            "the retry backoff is wrong",
            "mem-otto",
            "Otto Ek",
            100,
        );
        h.board
            .seed_comment_by("parked", "ask", PARK_QUESTION, SELF_ID, 200);
        h.board.seed_comment(
            "parked",
            "ran",
            &ran_text("me", UNIX_EPOCH + Duration::from_secs(200)),
            210,
        );
        if let Some(marker) = marker {
            h.board
                .seed_comment_by("parked", "park", marker, SELF_ID, 220);
        }
        if reply {
            h.board
                .seed_comment_named("parked", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 300);
        }
        h.board.set_clock(1000);
    }

    fn parked_board(h: &Harness, reply: bool) {
        parked_board_owned_by(h, reply, None);
    }

    #[test]
    fn a_badged_card_with_no_reply_is_left_alone_and_the_beat_claims_on() {
        let h = Harness::new(cfg(), "me");
        parked_board(&h, false);

        assert_eq!(h.poll_claim().as_deref(), Some("queued"));
        assert_eq!(h.board.card_reads(), ["parked"], "one full read, no more");
        assert!(is_badged(&h.board, "parked"));
        assert!(!h
            .board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::RemoveLabel { card, .. } if card == "parked")));
        assert!(h
            .board
            .comments_on("parked")
            .iter()
            .all(|c| !is_claim(&c.text)));
    }

    #[test]
    fn an_archived_badged_card_is_never_scanned() {
        let h = Harness::new(cfg(), "me");
        parked_board(&h, true);
        h.board.seed_archived("parked");

        assert_eq!(h.poll_claim().as_deref(), Some("queued"));
        assert!(h.board.card_reads().is_empty());
    }

    #[test]
    fn a_card_gone_between_the_two_reads_is_skipped() {
        let h = Harness::new(cfg(), "me");
        parked_board(&h, true);
        h.board.vanish_on_read("parked");

        assert_eq!(h.poll_claim().as_deref(), Some("queued"));
        assert_eq!(h.board.card_reads(), ["parked"]);
        assert!(h
            .board
            .comments_on("parked")
            .iter()
            .all(|c| !is_claim(&c.text)));
    }

    #[test]
    fn a_badged_card_whose_read_fails_stays_badged_and_the_beat_polls_on() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("In Progress", "parked", "Fix the retry backoff", "Body");
        h.board.seed_card_label("parked", AWAITING_LABEL);
        h.board
            .add_card("Up for Grabs", "queued", "Next up", "Body");
        h.board.set_clock(1000);
        h.board.fail("read card");

        assert_eq!(
            h.poll_claim().as_deref(),
            Some("queued"),
            "the beat polls on"
        );
        assert_eq!(
            h.diag.errs(),
            ["trello read card: no response (mock failure)"]
        );
        h.board.clear_failure();
        assert!(
            is_badged(&h.board, "parked"),
            "it stays badged, to be retried"
        );
    }

    #[test]
    fn a_badged_card_carrying_a_denied_label_is_skipped() {
        let h = Harness::new(
            BoardConfig {
                skip_labels: vec!["Hold".into()],
                only_labels: Some(vec!["Ready".into()]),
                ..cfg()
            },
            "me",
        );
        parked_board(&h, true);
        h.board.seed_card_label("parked", "Hold");
        h.board.seed_card_label("queued", "Ready");

        assert_eq!(h.poll_claim().as_deref(), Some("queued"));
        assert_eq!(h.board.card_reads(), ["parked"], "read, then vetoed");
        assert!(h
            .board
            .comments_on("parked")
            .iter()
            .all(|c| !is_claim(&c.text)));

        // The gate it does not re-apply: drop the veto and the parked card claims,
        // though it carries no `Ready`.
        let h2 = Harness::new(
            BoardConfig {
                only_labels: Some(vec!["Ready".into()]),
                ..cfg()
            },
            "me",
        );
        parked_board(&h2, true);
        h2.board.seed_card_label("queued", "Ready");
        assert_eq!(h2.poll_claim().as_deref(), Some("parked"));
    }

    #[test]
    fn a_badged_card_under_a_live_claim_is_stepped_over() {
        let h = Harness::new(cfg(), "me");
        parked_board(&h, true);
        h.board.seed_comment_by(
            "parked",
            "rival",
            &claim_text("other-host"),
            "mem-other",
            live_secs(5),
        );

        assert_eq!(h.poll_claim().as_deref(), Some("queued"));
        assert_eq!(h.board.card_reads(), ["parked"]);
    }

    #[test]
    fn a_badged_card_dragged_into_claim_from_is_claimed_once_and_unbadged() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board
            .add_card("Up for Grabs", "parked", "Fix the retry backoff", "Body");
        h.board.seed_card_label("parked", AWAITING_LABEL);
        h.board
            .seed_comment_by("parked", "ask", PARK_QUESTION, SELF_ID, 200);
        h.board.set_clock(1000);

        // Unanswered: stepped over, and left exactly as it was.
        let before = h.board.comments_on("parked");
        assert_eq!(h.poll_claim(), None);
        assert_eq!(h.board.comments_on("parked"), before);
        assert!(is_badged(&h.board, "parked"));
        assert!(!h
            .board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::RemoveLabel { .. })));

        // Answered: claimed once, and unbadged once.
        h.board
            .seed_comment_named("parked", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        assert_eq!(h.poll_claim().as_deref(), Some("parked"));
        assert_eq!(
            h.board
                .comments_on("parked")
                .iter()
                .filter(|c| is_claim(&c.text))
                .count(),
            1,
            "claimed once, by one scan or the other — never both"
        );
        assert_eq!(
            h.board
                .actions()
                .iter()
                .filter(
                    |a| matches!(a, Action::RemoveLabel { label, .. } if label == AWAITING_LABEL)
                )
                .count(),
            1,
        );
        assert!(!is_badged(&h.board, "parked"));
    }

    /// A labelled card in `Up for Grabs` that the service claims, parks through `ask`, and
    /// that stays in `claim_from` with its label: it waits for a reply, then is taken back.
    fn park_then_wait_for_a_reply(cfg: BoardConfig) {
        let h = Harness::new(cfg, "me");
        seed_park_board(&h.board);
        h.board.seed_card_label("card1", "Redo");

        // Claimed and parked, but not moved: it stays in `Up for Grabs`.
        let unit = h.poll().expect("claimed");
        assert_eq!(unit.card.id, "card1");
        let run = h.run(&unit, 2, ask(&h.board, "card1", fault("parked")));
        assert_eq!(run.outcome, UnitOutcome::Park);
        assert!(is_badged(&h.board, "card1"));
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .any(|c| is_park(&c.text)));

        // Nobody has answered: every poll after it claims nothing and writes nothing.
        let comments = h.board.comments_on("card1");
        let writes = h.board.actions().len();
        for _ in 0..2 {
            assert_eq!(h.poll_claim(), None);
            assert_eq!(h.board.comments_on("card1"), comments);
            assert_eq!(h.board.actions().len(), writes);
            assert!(is_badged(&h.board, "card1"));
            assert!(h
                .board
                .comments_on("card1")
                .iter()
                .any(|c| is_park(&c.text)));
        }

        // A human answers: the next poll takes it back, and the badge and marker come off.
        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
        assert!(!is_badged(&h.board, "card1"));
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_park(&c.text)));
    }

    #[test]
    fn a_parked_card_in_claim_from_waits_for_a_reply() {
        park_then_wait_for_a_reply(labelled_cfg("Redo"));
    }

    #[test]
    fn a_parked_card_in_claim_from_waits_for_a_reply_under_discuss_with() {
        park_then_wait_for_a_reply(BoardConfig {
            only_labels: Some(vec!["Redo".to_string()]),
            ..discuss_cfg(DiscussWith::Anyone)
        });
    }

    // --- Park ownership: a parked card goes back to the service that parked it ---

    #[test]
    fn a_parked_card_is_resumed_only_by_the_service_that_parked_it() {
        let board = Arc::new(MockBoard::new());
        let roster = [TEST_SERVICE, OTHER_SERVICE];
        let dev = Harness::on_board(Arc::clone(&board), park_cfg(), "me", TEST_SERVICE, &roster);
        seed_park_board(&board);
        board.add_list("Discussion");
        let discuss = Harness::on_board(
            Arc::clone(&board),
            BoardConfig {
                claim_from: vec!["Discussion".into()],
                ..park_cfg()
            },
            "me",
            OTHER_SERVICE,
            &roster,
        );

        park_beat(&dev);
        assert_eq!(
            board
                .comments_on("card1")
                .iter()
                .filter_map(|c| park_service(&c.text).map(str::to_string))
                .collect::<Vec<_>>(),
            [TEST_SERVICE],
        );
        board.seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);

        let before_comments = board.comments_on("card1");
        let before_actions = board.actions();
        assert_eq!(discuss.poll_claim(), None, "the discusser claims nothing");
        assert_eq!(
            board.comments_on("card1"),
            before_comments,
            "writes nothing"
        );
        assert_eq!(board.actions(), before_actions);
        assert!(is_badged(&board, "card1"));

        assert_eq!(dev.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn without_the_owner_marker_the_rival_service_takes_the_card() {
        let board = Arc::new(MockBoard::new());
        let roster = [TEST_SERVICE, OTHER_SERVICE];
        let dev = Harness::on_board(Arc::clone(&board), park_cfg(), "me", TEST_SERVICE, &roster);
        seed_park_board(&board);
        board.add_list("Discussion");
        let discuss = Harness::on_board(
            Arc::clone(&board),
            BoardConfig {
                claim_from: vec!["Discussion".into()],
                ..park_cfg()
            },
            "me",
            OTHER_SERVICE,
            &roster,
        );
        park_beat(&dev);
        board.seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        let marker = board
            .comments_on("card1")
            .into_iter()
            .find(|c| is_park(&c.text))
            .expect("the park wrote a marker");
        board.delete_comment("card1", &marker.id).unwrap();

        assert_eq!(discuss.poll_claim().as_deref(), Some("card1"));
    }

    #[test]
    fn instance_copies_of_one_service_are_one_park_owner() {
        for (parked_by, resumer) in [
            ("afkd::develop", "afkd::develop+1"),
            ("afkd::develop+1", "afkd::develop"),
            ("afkd::develop+1", "afkd::develop+2"),
        ] {
            let h = Harness::on_board(
                Arc::new(MockBoard::new()),
                cfg(),
                "me",
                // afkd strips the resumer's own name before `hello`; the marker's is
                // stripped here, on the read side.
                instance_base(resumer).unwrap_or(resumer),
                &[TEST_SERVICE, OTHER_SERVICE],
            );
            parked_board_owned_by(&h, true, Some(&park_text(parked_by)));
            assert_eq!(
                h.poll_claim().as_deref(),
                Some("parked"),
                "{resumer} must resume what {parked_by} parked"
            );
        }
    }

    #[test]
    fn a_parked_card_naming_no_owner_is_claimed_by_any_service() {
        for marker in [
            None,
            Some(PARK_MARKER.to_string()),
            Some(format!("{PARK_MARKER} service=")),
        ] {
            let h = Harness::on_board(
                Arc::new(MockBoard::new()),
                cfg(),
                "me",
                OTHER_SERVICE,
                &[TEST_SERVICE, OTHER_SERVICE],
            );
            parked_board_owned_by(&h, true, marker.as_deref());
            assert_eq!(h.poll_claim().as_deref(), Some("parked"), "{marker:?}");
        }
    }

    fn two_service_identity(service: &str) -> Identity {
        Identity {
            owner: "me".into(),
            service: service.into(),
            roster: vec![TEST_SERVICE.into(), OTHER_SERVICE.into()],
        }
    }

    #[test]
    fn a_park_marker_naming_a_vanished_service_is_taken_over_with_one_line() {
        let h = Harness::as_service(
            Arc::new(MockBoard::new()),
            cfg(),
            two_service_identity(TEST_SERVICE),
        );
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("In Progress", "parked", NARRATED_TITLE, "Body");
        h.board.seed_card_label("parked", AWAITING_LABEL);
        h.board
            .seed_comment_by("parked", "ask", PARK_QUESTION, SELF_ID, 200);
        h.board.seed_comment(
            "parked",
            "ran",
            &ran_text("me", UNIX_EPOCH + Duration::from_secs(200)),
            210,
        );
        h.board
            .seed_comment_by("parked", "park", &park_text("afkd::groom"), SELF_ID, 220);
        h.board
            .seed_comment_named("parked", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 300);
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim().as_deref(), Some("parked"));
        let handovers: Vec<String> = h
            .diag
            .narrated()
            .into_iter()
            .filter(|l| l.contains("no longer runs"))
            .collect();
        assert_eq!(
            handovers,
            [orphan_line(&narrated_card(NARRATED_TITLE), "afkd::groom")]
        );
        assert!(
            handovers[0].contains(NARRATED_TITLE) && handovers[0].contains("afkd::groom"),
            "{}",
            handovers[0]
        );
        assert!(h.diag.errs().is_empty(), "a handover is not a problem");
    }

    #[test]
    fn a_card_owned_by_a_live_sibling_is_swept_past_in_silence() {
        let h = Harness::as_service(
            Arc::new(MockBoard::new()),
            cfg(),
            two_service_identity(OTHER_SERVICE),
        );
        parked_board_owned_by(&h, true, Some(&park_text(TEST_SERVICE)));
        h.board.seed_archived("queued");

        for _ in 0..3 {
            assert!(h.poll().is_none());
        }
        assert!(h.diag.narrated().is_empty(), "{:?}", h.diag.narrated());
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    #[test]
    fn a_park_leaves_exactly_one_owner_marker_and_the_reclaim_removes_it() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        h.board
            .seed_comment_by("card1", "stale-park", &park_text("afkd::old"), SELF_ID, 150);

        park_beat(&h);

        let markers: Vec<Comment> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| is_park(&c.text))
            .collect();
        assert_eq!(
            texts(&markers),
            [park_text(TEST_SERVICE)],
            "exactly one marker, and it is this service's"
        );
        assert!(h.board.actions().iter().any(|a| matches!(
            a,
            Action::DeleteComment { card, comment } if card == "card1" && comment == "stale-park"
        )));

        let live = markers[0].id.clone();
        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
        assert!(!is_badged(&h.board, "card1"));
        assert!(h.board.actions().iter().any(|a| matches!(
            a,
            Action::DeleteComment { card, comment } if card == "card1" && *comment == live
        )));
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_park(&c.text)));
    }

    #[test]
    fn a_re_park_deletes_each_marker_exactly_once() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);

        park_beat(&h);
        let first = h
            .board
            .comments_on("card1")
            .into_iter()
            .find(|c| is_park(&c.text))
            .expect("the park wrote a marker");
        h.board
            .seed_comment_named("card1", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
        assert_eq!(park_beat(&h), None);

        let markers: Vec<Comment> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| is_park(&c.text))
            .collect();
        assert_eq!(texts(&markers), [park_text(TEST_SERVICE)]);
        assert_ne!(markers[0].id, first.id, "the second park posts its own");

        let deletes: Vec<String> = h
            .board
            .actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::DeleteComment { card, comment } if card == "card1" => Some(comment),
                _ => None,
            })
            .collect();
        assert_eq!(deletes.iter().filter(|c| **c == first.id).count(), 1);
        let mut once = deletes.clone();
        once.sort();
        once.dedup();
        assert_eq!(
            once.len(),
            deletes.len(),
            "no id deleted twice: {deletes:?}"
        );
        assert!(h.diag.errs().is_empty(), "{:?}", h.diag.errs());
    }

    #[test]
    fn the_park_marker_never_reaches_a_brief_or_the_feedback_delta() {
        let thread = vec![
            self_comment("ask", PARK_QUESTION, 200),
            comment("reply", PARK_REPLY, 300),
            self_comment("park", &park_text(TEST_SERVICE), 310),
        ];
        let delta = feedback_comments(&thread, SELF_ID);
        assert_eq!(
            delta.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["reply"]
        );
        let brief = brief_text(&narrated_card(NARRATED_TITLE), &thread, SELF_ID);
        assert!(!brief.contains(PARK_MARKER), "{brief}");
        assert!(brief.contains("drop the label idea entirely."), "{brief}");
    }

    #[test]
    fn the_park_marker_is_not_the_discuss_tail_boundary() {
        let gate = DiscussGate {
            self_id: SELF_ID.to_string(),
            anyone: true,
            allowed: HashSet::new(),
        };
        let answered = vec![
            self_comment("ask", PARK_QUESTION, 200),
            comment("reply", PARK_REPLY, 300),
            self_comment("park", &park_text(TEST_SERVICE), 310),
        ];
        assert!(discuss_tail_passes(&answered, &gate));
        // Were the marker counted as speech, nothing would ever be newer than it.
        let spoke_incl_marker = answered
            .iter()
            .filter(|c| c.author == SELF_ID)
            .map(|c| c.posted_at)
            .max()
            .unwrap();
        assert!(!answered
            .iter()
            .any(|c| c.posted_at > spoke_incl_marker && c.author != SELF_ID));
        let unanswered = vec![
            self_comment("ask", PARK_QUESTION, 200),
            self_comment("park", &park_text(TEST_SERVICE), 210),
        ];
        assert!(!discuss_tail_passes(&unanswered, &gate));
    }

    /// A badged, unanswered card at the head of `claim_from`, with `marker` under it: both
    /// scans step over it until [`answer_parked_card`] gives it a human reply.
    fn badged_card_in_claim_from(board: &MockBoard, marker: Option<&str>) {
        board.add_list("Up for Grabs");
        board.add_list("In Progress");
        board.add_card("Up for Grabs", "parked", NARRATED_TITLE, "Body");
        board.seed_card_label("parked", AWAITING_LABEL);
        board.seed_comment_by("parked", "ask", PARK_QUESTION, SELF_ID, 200);
        if let Some(marker) = marker {
            board.seed_comment_by("parked", "park", marker, SELF_ID, 220);
        }
        board.set_clock(1000);
    }

    /// A human's reply on the parked card, after every word afkd wrote on it.
    fn answer_parked_card(board: &MockBoard) {
        board.seed_comment_named("parked", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 2000);
    }

    #[test]
    fn a_badged_card_in_another_services_claim_from_is_left_for_its_owner() {
        let h = Harness::on_board(
            Arc::new(MockBoard::new()),
            cfg(),
            "me",
            OTHER_SERVICE,
            &[TEST_SERVICE, OTHER_SERVICE],
        );
        badged_card_in_claim_from(&h.board, Some(&park_text(TEST_SERVICE)));
        let before = h.board.comments_on("parked");

        assert_eq!(h.poll_claim(), None);
        assert_eq!(h.board.comments_on("parked"), before);
        assert!(!h.board.actions().iter().any(|a| matches!(
            a,
            Action::RemoveLabel { label, .. } if label == AWAITING_LABEL
        )));
        assert!(!h
            .board
            .actions()
            .iter()
            .any(|a| matches!(a, Action::DeleteComment { .. })));
        assert!(is_badged(&h.board, "parked"));
        assert_eq!(
            park_owner(&h.board.comments_on("parked")),
            Some(TEST_SERVICE)
        );
    }

    #[test]
    fn the_parking_service_claims_its_own_badged_card_from_its_own_claim_from() {
        for parked_by in [
            TEST_SERVICE,
            &format!("{TEST_SERVICE}+1"),
            &format!("{TEST_SERVICE}+12"),
        ] {
            let h = Harness::on_board(
                Arc::new(MockBoard::new()),
                cfg(),
                "me",
                TEST_SERVICE,
                &[TEST_SERVICE, OTHER_SERVICE],
            );
            badged_card_in_claim_from(&h.board, Some(&park_text(parked_by)));

            // Unanswered: stepped over, whichever spelling parked it, and left as it was.
            let before = h.board.comments_on("parked");
            assert_eq!(h.poll_claim(), None, "{parked_by}");
            assert_eq!(h.board.comments_on("parked"), before, "{parked_by}");
            assert!(is_badged(&h.board, "parked"), "{parked_by}");

            // Answered: claimed, and the badge and marker come off.
            answer_parked_card(&h.board);
            assert_eq!(h.poll_claim().as_deref(), Some("parked"), "{parked_by}");
            assert!(!is_badged(&h.board, "parked"), "{parked_by}");
            assert!(h
                .board
                .comments_on("parked")
                .iter()
                .all(|c| !is_park(&c.text)));
        }
    }

    #[test]
    fn an_unmarked_badged_card_in_another_services_claim_from_is_still_claimed() {
        let h = Harness::on_board(
            Arc::new(MockBoard::new()),
            cfg(),
            "me",
            OTHER_SERVICE,
            &[TEST_SERVICE, OTHER_SERVICE],
        );
        badged_card_in_claim_from(&h.board, None);
        answer_parked_card(&h.board);

        assert_eq!(h.poll_claim().as_deref(), Some("parked"));
        assert!(!is_badged(&h.board, "parked"));
    }

    #[test]
    fn the_newest_park_marker_decides_ownership_whatever_order_the_board_returns() {
        for (newest, claimed) in [(TEST_SERVICE, false), ("afkd::gone", true)] {
            for newest_first in [false, true] {
                let stale = if newest == TEST_SERVICE {
                    "afkd::gone"
                } else {
                    TEST_SERVICE
                };
                let h = Harness::on_board(
                    Arc::new(MockBoard::new()),
                    cfg(),
                    "me",
                    OTHER_SERVICE,
                    &[TEST_SERVICE, OTHER_SERVICE],
                );
                badged_card_in_claim_from(&h.board, None);
                let (first, second) = if newest_first {
                    (("new", newest, 300), ("old", stale, 220))
                } else {
                    (("old", stale, 220), ("new", newest, 300))
                };
                for (id, service, at) in [first, second] {
                    h.board
                        .seed_comment_by("parked", id, &park_text(service), SELF_ID, at);
                }
                answer_parked_card(&h.board);

                let label = format!("newest {newest}, board order first={}", first.1);
                assert_eq!(
                    park_owner(&h.board.comments_on("parked")),
                    Some(newest),
                    "{label}"
                );
                assert_eq!(h.poll_claim().is_some(), claimed, "{label}");
            }
        }
    }

    #[test]
    fn an_orphaned_parked_card_narrates_the_same_takeover_from_either_route() {
        let gone = "afkd::groom";

        // Route 1 — the parked sweep: answered, and sitting in `In Progress`.
        let swept = Harness::as_service(
            Arc::new(MockBoard::new()),
            cfg(),
            two_service_identity(TEST_SERVICE),
        );
        badged_card_in_claim_from(&swept.board, Some(&park_text(gone)));
        swept
            .board
            .move_card("parked", "In Progress", ListPosition::Top)
            .unwrap();
        swept.board.seed_comment(
            "parked",
            "ran",
            &ran_text("me", UNIX_EPOCH + Duration::from_secs(200)),
            210,
        );
        swept
            .board
            .seed_comment_named("parked", "reply", PARK_REPLY, "mem-otto", "Otto Ek", 300);

        // Route 2 — the ordinary list scan: answered, sitting in `claim_from`, and the
        // sweep's `read card` fails, so only the list scan can take it. `read card
        // fields`, the claim's own read of the handle, is a different stage and works.
        let scanned = Harness::as_service(
            Arc::new(MockBoard::new()),
            cfg(),
            two_service_identity(TEST_SERVICE),
        );
        badged_card_in_claim_from(&scanned.board, Some(&park_text(gone)));
        answer_parked_card(&scanned.board);
        scanned.board.fail("read card");

        let mut lines = Vec::new();
        for (h, errs) in [
            (&swept, Vec::new()),
            (
                &scanned,
                vec!["trello read card: no response (mock failure)".to_string()],
            ),
        ] {
            assert_eq!(h.poll_claim().as_deref(), Some("parked"));
            let handovers: Vec<String> = h
                .diag
                .narrated()
                .into_iter()
                .filter(|l| l.contains("no longer runs"))
                .collect();
            assert_eq!(handovers.len(), 1, "{:?}", h.diag.narrated());
            assert_eq!(h.diag.errs(), errs);
            lines.push(handovers.into_iter().next().unwrap());
        }
        assert_eq!(lines[0], lines[1], "one line, not two spellings");
        assert_eq!(lines[0], orphan_line(&narrated_card(NARRATED_TITLE), gone));
    }

    /// An unbadged poll asks the board what it always asked, and one read more once the claim
    /// is won: the card's handle fields.
    #[test]
    fn an_unbadged_poll_asks_the_board_exactly_what_it_asked_before() {
        let plain = Harness::new(cfg(), "me");
        seed_source_card(&plain.board, "card1");
        plain
            .board
            .add_card("Up for Grabs", "card2", "Next up", "Body");
        plain.board.set_clock(1000);
        assert_eq!(plain.poll_claim().as_deref(), Some("card1"));
        assert_eq!(
            plain.board.calls(),
            [
                "board cards",
                "resolve list",
                "list cards",
                "post comment",
                "read comments",
                "read card fields",
            ],
        );

        let badged = Harness::new(cfg(), "me");
        seed_source_card(&badged.board, "card1");
        badged
            .board
            .add_card("Up for Grabs", "card2", "Next up", "Body");
        badged.board.seed_card_label("card1", AWAITING_LABEL);
        badged
            .board
            .seed_comment_by("card1", "park", &park_text(TEST_SERVICE), SELF_ID, 200);
        badged.board.set_clock(1000);
        // The unanswered `card1` is stepped over and `card2` is claimed.
        assert_eq!(badged.poll_claim().as_deref(), Some("card2"));
        let calls = badged.board.calls();
        let count = |stage: &str| calls.iter().filter(|c| **c == stage).count();
        assert_eq!(
            count("resolve member"),
            1,
            "the sweep's, reused by the list scan: {calls:?}"
        );
        assert_eq!(
            count("read comments"),
            2,
            "the reply test on `card1`, then the claim's re-read of `card2`: {calls:?}"
        );
    }

    #[test]
    fn forty_badged_cards_are_read_sixteen_a_beat_and_all_within_three() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        for n in 0..40 {
            let id = format!("p{n:02}");
            h.board.add_card("In Progress", &id, "Parked", "Body");
            h.board.seed_card_label(&id, AWAITING_LABEL);
            h.board
                .seed_comment_by(&id, &format!("ask-{id}"), PARK_QUESTION, SELF_ID, 200);
        }
        h.board.set_clock(1000);

        assert_eq!(h.poll_claim(), None);
        assert_eq!(h.board.card_reads().len(), PARK_SCAN_MAX);
        assert_eq!(
            h.board.card_reads(),
            (0..16).map(|n| format!("p{n:02}")).collect::<Vec<_>>(),
        );
        assert_eq!(h.poll_claim(), None);
        assert_eq!(h.poll_claim(), None);
        let reached: HashSet<String> = h.board.card_reads().into_iter().collect();
        assert_eq!(reached.len(), 40);
        assert_eq!(h.board.card_reads().len(), 3 * PARK_SCAN_MAX);
    }

    // --- The park's own delivery verdict ---

    /// The park's own board writes all land in `finish` — the badge first, the claim's
    /// release last — and nothing else is written: the slots afkd runs after are its own.
    #[test]
    fn a_parks_own_writes_land_in_finish_in_order() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        park_beat(&h);

        assert_eq!(
            h.board
                .actions()
                .iter()
                .filter_map(|a| match a {
                    Action::Move { list, .. } => Some(format!("move {list}")),
                    Action::AddLabel { label, .. } => Some(format!("label {label}")),
                    Action::DeleteComment { comment, .. } if comment == "c1000" => {
                        Some("release".to_string())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [format!("label {AWAITING_LABEL}"), "release".to_string()]
        );
    }

    /// The park whose badge cannot reach the board, driven through one beat. The key the
    /// `held` finish leaves.
    fn a_park_whose_badge_cannot_land() -> (Harness, String) {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        h.board.fail("add label");
        let held = park_beat(&h).expect("the park is undelivered");
        (h, held)
    }

    /// A park whose badge fails is undelivered and holds the claim, with the agent's
    /// question already on the card.
    #[test]
    fn a_park_whose_badge_fails_is_undelivered_and_holds_the_claim() {
        let (h, held) = a_park_whose_badge_cannot_land();
        assert_eq!(held, "trello:card1");
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .any(|c| is_claim(&c.text)));
        assert!(!is_badged(&h.board, "card1"));
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .any(|c| c.text == PARK_QUESTION));
    }

    /// The release that follows delivers what the finish still owes — the badge, then the
    /// claim's release — and replays nothing a slot did.
    #[test]
    fn a_recovered_board_delivers_the_owed_badge_then_the_release() {
        let (h, held) = a_park_whose_badge_cannot_land();
        h.board.clear_failure();

        assert_eq!(h.release(&held), Some(true));
        assert_eq!(
            h.board
                .actions()
                .iter()
                .filter_map(|a| match a {
                    Action::Move { list, .. } => Some(format!("move {list}")),
                    Action::AddLabel { label, .. } => Some(format!("label {label}")),
                    Action::DeleteComment { .. } => Some("release".to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [format!("label {AWAITING_LABEL}"), "release".to_string()],
        );
        assert!(is_badged(&h.board, "card1"));
    }

    #[test]
    fn a_park_posts_the_owner_marker_before_it_releases_the_claim() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);

        park_beat(&h);

        assert_eq!(
            h.board
                .calls()
                .into_iter()
                .filter(|c| matches!(*c, "post comment" | "delete comment"))
                .collect::<Vec<_>>(),
            [
                "post comment",   // the claim
                "post comment",   // the agent's question
                "post comment",   // the `[afkd-ran]` watermark
                "post comment",   // the `[afkd-park]` owner marker
                "delete comment"  // …and only then the lease
            ],
        );
        let markers: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .filter(|c| is_ran(&c.text) || is_park(&c.text))
            .map(|c| c.text)
            .collect();
        assert_eq!(
            markers,
            [
                ran_text("me", UNIX_EPOCH + Duration::from_secs(100)),
                park_text(TEST_SERVICE)
            ],
        );
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_claim(&c.text)));
        assert!(is_badged(&h.board, "card1"));
    }

    #[test]
    fn a_park_whose_marker_cannot_land_holds_the_claim_until_the_release_posts_it() {
        let h = Harness::new(park_cfg(), "me");
        seed_park_board(&h.board);
        h.board.fail_post_matching(PARK_MARKER);

        let held = park_beat(&h).expect("the park is undelivered");
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .any(|c| is_claim(&c.text)));
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_park(&c.text)));
        assert!(is_badged(&h.board, "card1"));
        let posted = h.board.comments_on("card1");
        assert!(
            posted.iter().any(|c| c.text == PARK_QUESTION)
                && posted.iter().any(|c| is_ran(&c.text))
        );

        let before = h.board.calls().len();
        h.board.clear_failure();
        assert_eq!(h.release(&held), Some(true));
        assert_eq!(
            h.board.calls()[before..]
                .iter()
                .copied()
                .filter(|c| matches!(*c, "post comment" | "delete comment"))
                .collect::<Vec<_>>(),
            ["post comment", "delete comment"],
            "the marker, then the lease"
        );
        assert_eq!(
            h.board
                .comments_on("card1")
                .into_iter()
                .filter(|c| is_park(&c.text))
                .map(|c| c.text)
                .collect::<Vec<_>>(),
            [park_text(TEST_SERVICE)],
        );
        assert!(h
            .board
            .comments_on("card1")
            .iter()
            .all(|c| !is_claim(&c.text)));
    }

    #[test]
    fn a_park_owed_past_the_retry_window_returns_the_card_to_claim_from_with_the_question_on_it() {
        let (h, held) = a_park_whose_badge_cannot_land();
        assert_eq!(h.release(&held), Some(false));
        h.clock.advance(RETRY_FOR);
        assert_eq!(h.release(&held), Some(true));
        assert!(h
            .diag
            .errs()
            .iter()
            .any(|l| l.contains("giving up on the finish")));
        assert!(h.board.actions().iter().any(|a| matches!(
            a,
            Action::Move { card, list, position }
                if card == "card1" && list == "Up for Grabs" && *position == ListPosition::Bottom
        )));
        let comments = h.board.comments_on("card1");
        assert!(comments.iter().all(|c| !is_claim(&c.text)));
        assert!(comments.iter().any(|c| c.text == PARK_QUESTION));
    }

    // --- Keeping the claim alive for the life of the run ---

    #[test]
    fn a_card_with_an_edited_claim_is_stepped_over() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.nest_comments("card1");
        h.board.seed_comment_renewed(
            "card1",
            "rival1",
            &claim_text("other"),
            live_secs(36_000),
            live_secs(60),
        );
        h.board.set_clock(live_secs(0));

        assert!(
            h.poll().is_none(),
            "we claimed a card a live run is holding"
        );
        assert_eq!(h.board.actions(), vec![]);
        let ids: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["rival1"]);
    }

    #[test]
    fn an_edited_claim_loses_us_the_race_past_the_pre_scan() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.board.nest_comments("card1");
        h.board
            .seed_comment_renewed("card1", "rival1", &claim_text("other"), 500, 39_940);
        h.board.set_clock(40_000);

        assert!(h.poll().is_none());
        let ids: Vec<String> = h
            .board
            .comments_on("card1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["rival1"]);
        assert!(deleted(&h.board, "c40000"));
    }

    #[test]
    fn renewing_a_claim_edits_the_marker_in_place() {
        let owner = "afkd-4242";
        let h = Harness::new(cfg(), owner);
        seed_source_card(&h.board, "card1");
        h.board
            .seed_comment("card1", "myclaim", &claim_text(owner), 1);
        h.board.set_clock(50_000);

        h.units.renew(&claimed_unit("card1"), 3, &h.diag);

        let renewed = claim_renewal_text(owner, 3);
        assert_eq!(
            h.board.actions(),
            vec![Action::EditComment {
                card: "card1".into(),
                comment: "myclaim".into(),
                text: renewed.clone(),
            }],
        );
        let comments = h.board.comments_on("card1");
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].id, "myclaim");
        assert_eq!(comments[0].text, renewed);
        assert!(is_claim(&comments[0].text));
        assert!(comments[0].renewed_at > comments[0].posted_at);
    }

    #[test]
    fn a_failing_renewal_raises_one_diagnostic_and_nothing_else() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        let claim = claim_text("me");
        h.board.seed_comment("card1", "myclaim", &claim, 1);
        h.board.fail("edit comment");

        h.units.renew(&claimed_unit("card1"), 1, &h.diag);

        assert_eq!(
            h.diag.errs(),
            ["trello edit comment: no response (mock failure)"]
        );
        assert_eq!(h.board.comments_on("card1")[0].text, claim);
    }

    // --- The poll's scan budget ---

    /// A list of cards each held by an earlier live rival, so every candidate costs one
    /// lost race — one settle — and a scan over twenty-five of them outruns the budget.
    #[test]
    fn the_list_scan_stops_at_its_budget_and_says_so_once() {
        let h = Harness::new(cfg(), "me");
        h.board.add_list("Up for Grabs");
        for n in 0..25 {
            let id = format!("card{n:02}");
            h.board.add_card("Up for Grabs", &id, "Title", "Body");
            h.board
                .seed_comment(&id, &format!("rival{n}"), &claim_text("rival"), 500);
        }
        h.board.set_clock(1000);

        assert!(h.poll().is_none());
        assert_eq!(
            h.clock.sleeps().len(),
            7,
            "seven settles fill the 20s budget, and the scan stops there"
        );
        assert_eq!(
            h.diag.errs(),
            [
                "trello poll: the scan ran past its 20s budget; the rest of it waits for the \
              next poll"
            ]
        );
        assert_eq!(
            h.board
                .calls()
                .iter()
                .filter(|c| **c == "post comment")
                .count(),
            7,
            "the eighth card is never posted to"
        );
    }

    /// A scan that spends its budget on the first list never reads the next: seven of the
    /// twenty rival-held cards fill it, and the claimable card in the second list waits.
    #[test]
    fn a_scan_spent_on_one_list_reads_no_later_list() {
        let h = Harness::new(two_lists_cfg(), "me");
        seed_two_lists(&h.board);
        for n in 0..20 {
            let id = format!("idea{n:02}");
            h.board.add_card("Ideas 💡", &id, "Title", "Body");
            h.board
                .seed_comment(&id, &format!("rival{n}"), &claim_text("rival"), 500);
        }
        h.board.set_clock(1000);

        assert!(h.poll().is_none());
        assert_eq!(h.clock.sleeps().len(), 7);
        assert_eq!(
            h.board
                .calls()
                .iter()
                .filter(|c| **c == "list cards")
                .count(),
            1
        );
        assert!(h.board.comments_on("card1").is_empty());
        assert_eq!(
            h.diag.errs(),
            [
                "trello poll: the scan ran past its 20s budget; the rest of it waits for the \
              next poll"
            ]
        );
    }

    /// The sweep checks the budget before each card read, so a slow board stops it too,
    /// and the beat ends idle rather than reaching `claim_from`. Every clock read here
    /// costs ten seconds: the first card is read, the second check finds the budget
    /// spent.
    #[test]
    fn the_parked_sweep_stops_at_its_budget() {
        let h = Harness {
            clock: FakeClock::ticking(Duration::from_secs(10)),
            ..Harness::new(cfg(), "me")
        };
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        for n in 0..3 {
            let id = format!("p{n}");
            h.board.add_card("In Progress", &id, "Parked", "Body");
            h.board.seed_card_label(&id, AWAITING_LABEL);
            h.board
                .seed_comment_by(&id, &format!("ask-{id}"), PARK_QUESTION, SELF_ID, 200);
        }
        h.board
            .add_card("Up for Grabs", "queued", "Next up", "Body");

        assert!(h.poll().is_none(), "the beat ends idle");
        assert_eq!(h.board.card_reads(), ["p0"], "no card read past the budget");
        assert!(
            !h.board.calls().contains(&"resolve list"),
            "claim_from is not reached: {:?}",
            h.board.calls()
        );
        assert_eq!(h.diag.errs().len(), 1, "{:?}", h.diag.errs());
    }

    // --- The call's claim reserve ---

    const RESERVE_LINE: &str = "trello poll: less than 60s of the call's 585s budget is left; \
                                the rest of the scan waits for the next poll";

    /// How many comments the board was asked to post — each one a claim, on a poll.
    fn claim_posts(board: &MockBoard) -> usize {
        board
            .calls()
            .iter()
            .filter(|c| **c == "post comment")
            .count()
    }

    /// A call with less than the claim reserve left ends the scan before any claim is
    /// posted, idle and with one line saying why — a claimable card waits for the next
    /// beat rather than risk a lease the call could not see through.
    #[test]
    fn a_scan_with_less_than_the_claim_reserve_left_posts_no_claim() {
        let h = Harness::new(cfg(), "me");
        seed_source_card(&h.board, "card1");
        h.units.set_call_deadline(Some(
            h.clock.now() + CLAIM_RESERVE - Duration::from_millis(1),
        ));

        assert!(h.poll().is_none(), "the beat ends idle");
        assert_eq!(claim_posts(&h.board), 0, "{:?}", h.board.calls());
        assert!(h.board.comments_on("card1").is_empty());
        assert_eq!(h.diag.errs(), [RESERVE_LINE]);
        assert!(h.diag.narrated().is_empty());

        // The same card claims on a beat with the budget intact.
        h.units.set_call_deadline(Some(h.clock.now() + CALL_BUDGET));
        assert_eq!(h.poll_claim().as_deref(), Some("card1"));
    }

    /// The reserve is re-checked right before each claim, not only at the top of each
    /// candidate: a slow read in between can spend it. Every clock read here costs two
    /// seconds against a deadline five past the reserve from the first — the scan starts with
    /// 63s left, the candidate's check finds 61s, and the check before its claim finds 59s. Both the
    /// parked sweep (a card read between) and the list scan stop there.
    #[test]
    fn a_candidate_short_of_the_claim_reserve_by_its_claim_posts_none() {
        // The parked sweep: an answered question, which it would otherwise re-claim.
        let h = Harness {
            clock: FakeClock::ticking(Duration::from_secs(2)),
            ..Harness::new(cfg(), "me")
        };
        h.board.add_list("Up for Grabs");
        h.board.add_list("In Progress");
        h.board
            .add_card("In Progress", "p0", "Parked — 修复 🚨", "Body");
        h.board.seed_card_label("p0", AWAITING_LABEL);
        h.board
            .seed_comment_by("p0", "ask-p0", PARK_QUESTION, SELF_ID, 200);
        h.board.seed_comment_by(
            "p0",
            "reply-p0",
            "Yes — ship it,\nbut keep the flag.",
            "marisa",
            300,
        );
        h.board
            .add_card("Up for Grabs", "queued", "Next up", "Body");
        let read0 = h.clock.now();
        h.units
            .set_call_deadline(Some(read0 + CLAIM_RESERVE + Duration::from_secs(5)));

        assert!(h.poll().is_none(), "the beat ends idle");
        assert_eq!(h.board.card_reads(), ["p0"]);
        assert_eq!(claim_posts(&h.board), 0, "{:?}", h.board.calls());
        assert!(
            !h.board.calls().contains(&"resolve list"),
            "claim_from is not reached: {:?}",
            h.board.calls()
        );
        assert_eq!(h.diag.errs(), [RESERVE_LINE]);

        // The list scan: one plain card, and nothing badged.
        let h = Harness {
            clock: FakeClock::ticking(Duration::from_secs(2)),
            ..Harness::new(cfg(), "me")
        };
        seed_source_card(&h.board, "card1");
        let read0 = h.clock.now();
        h.units
            .set_call_deadline(Some(read0 + CLAIM_RESERVE + Duration::from_secs(5)));

        assert!(h.poll().is_none(), "the beat ends idle");
        assert!(h.board.calls().contains(&"list cards"));
        assert_eq!(claim_posts(&h.board), 0, "{:?}", h.board.calls());
        assert_eq!(h.diag.errs(), [RESERVE_LINE]);
    }

    /// A two-list sweep resolves its lists ahead of the check before its claim, so the
    /// check still stands between the last request and the post. The clock as above: the
    /// mock's requests read none, so the resolves cost no tick and the check finds 59s.
    #[test]
    fn a_two_list_sweep_resolves_before_its_reserve_check() {
        let h = Harness {
            clock: FakeClock::ticking(Duration::from_secs(2)),
            ..Harness::new(two_lists_cfg(), "me")
        };
        seed_two_lists(&h.board);
        seed_answered_park(&h.board, "Up for Grabs", "p0", None);
        let read0 = h.clock.now();
        h.units
            .set_call_deadline(Some(read0 + CLAIM_RESERVE + Duration::from_secs(5)));

        assert!(h.poll().is_none(), "the beat ends idle");
        assert_eq!(claim_posts(&h.board), 0, "{:?}", h.board.calls());
        assert_eq!(h.diag.errs(), [RESERVE_LINE]);
        let calls = h.board.calls();
        let read = calls
            .iter()
            .position(|c| *c == "read card")
            .expect("p0 read");
        assert_eq!(
            calls[read + 1..]
                .iter()
                .filter(|c| **c == "resolve list")
                .count(),
            2,
            "{calls:?}"
        );
    }
}
