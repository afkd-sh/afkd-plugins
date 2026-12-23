//! The `issue` kind's intake: find the issues waiting in a `claim_from` status, claim one
//! with a marker comment, and hand it over as a unit.
//!
//! The first poll that reaches Jira reads the account, the address people open the site at
//! and whether it has Jira Software's rank, and keeps them. Issues are then taken in rank
//! order, or oldest first without that rank. Jira's search lags behind its issues, so an
//! issue is read itself before a marker is posted on it, and again once the claim is won: a
//! claim on an issue that moved on is dropped.

use std::time::{Instant, SystemTime};

use serde_json::Map;

use crate::claim::{
    claim_renewal_text, claim_text, is_control_marker, is_live, won_claim, ClaimKey, ClaimMarker,
    CLAIM_SETTLE,
};
use crate::client::{Client, Comment, Issue};
use crate::common::{Clock, Diag, CLAIM_RESERVE, POLL_BUDGET};
use crate::error::JiraError;
use crate::settings::IntakeConfig;
use crate::wire::{IssueFields, WireFile, WireUnit};
use crate::TASK_FILE;

/// What the first poll learns of the site, kept for the service's life.
#[derive(Debug, Clone)]
struct Session {
    /// The account afkd writes as.
    me: String,
    /// The address a person opens the site at.
    base_url: String,
    /// What the search orders by.
    order: String,
}

/// The intake of one armed service.
pub(crate) struct Intake {
    client: Client,
    config: IntakeConfig,
    /// This afkd process's claim owner.
    owner: String,
    session: Option<Session>,
}

impl Intake {
    /// The intake `config` describes, claiming as `owner`. Nothing is sent yet.
    pub(crate) fn new(config: IntakeConfig, owner: String) -> Self {
        Self {
            client: Client::new(&config.site),
            config,
            owner,
            session: None,
        }
    }

    /// The client the intake reaches Jira through.
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// The url of the site issues are claimed from.
    pub(crate) fn site(&self) -> &str {
        self.config.site.url()
    }

    /// Delete the claim `key` names.
    pub(crate) fn drop_claim(&self, key: &ClaimKey) -> Result<(), JiraError> {
        self.client.delete_comment(key.issue, key.comment)
    }

    /// Keep the claim `key` names alive, for the `renewal`th time.
    pub(crate) fn renew(&self, key: &ClaimKey, renewal: u64) -> Result<(), JiraError> {
        let text = claim_renewal_text(&self.owner, renewal);
        self.client.edit_comment(key.issue, key.comment, &text)
    }

    /// Claim the next issue waiting, and return its unit: `None` when none is, or the scan
    /// ran out of its budget or of the call's, which ends at `deadline`.
    ///
    /// # Errors
    ///
    /// Returns what kept the site from being read: an idle beat, tried again on the next
    /// one.
    pub(crate) fn claim_next(
        &mut self,
        deadline: Instant,
        clock: &dyn Clock,
        diag: &dyn Diag,
    ) -> Result<Option<WireUnit>, JiraError> {
        let started = clock.now();
        let session = match &self.session {
            Some(session) => session.clone(),
            None => self.session.insert(self.read_session()?).clone(),
        };
        let jql = jql(&self.config, &session.order);
        let spent = || {
            let now = clock.now();
            let spent = now.duration_since(started) >= POLL_BUDGET
                || deadline.saturating_duration_since(now) < CLAIM_RESERVE;
            if spent {
                diag.err(&"poll: out of time; the rest of the scan waits for the next poll");
            }
            spent
        };
        let mut page = None;
        loop {
            let found = self.client.search(&jql, page.as_deref())?;
            for issue in found.ids {
                if spent() {
                    return Ok(None);
                }
                match self.consider(issue, &session, clock, diag) {
                    Ok(None) => {}
                    Ok(unit) => return Ok(unit),
                    // One issue Jira refuses must not stop the ones behind it.
                    Err(error) if error.transient() => return Err(error),
                    Err(error) => diag.err(&error),
                }
            }
            match found.next {
                Some(next) if !spent() => page = Some(next),
                _ => return Ok(None),
            }
        }
    }

    fn read_session(&self) -> Result<Session, JiraError> {
        let me = self.client.myself()?.id;
        let base_url = self.client.base_url()?;
        let order = match self.client.rank_field()? {
            Some(rank) => format!("cf[{rank}]"),
            None => "created".to_string(),
        };
        Ok(Session {
            me,
            base_url,
            order,
        })
    }

    /// The issue `id` as it is now, if it is still one to claim: in a configured project and
    /// a `claim_from` status.
    fn claimable(&self, id: u64) -> Result<Option<Issue>, JiraError> {
        let issue = self.client.issue(id)?;
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let in_project = self.config.projects.iter().any(|named| {
            [&issue.project, &issue.project_name, &issue.project_id]
                .iter()
                .any(|own| same(named, own))
        });
        let waiting = self
            .config
            .claim_from
            .iter()
            .any(|status| same(status, &issue.status));
        Ok((in_project && waiting).then_some(issue))
    }

    /// Claim the issue `id` unless someone holds it or it has moved on.
    fn consider(
        &self,
        id: u64,
        session: &Session,
        clock: &dyn Clock,
        diag: &dyn Diag,
    ) -> Result<Option<WireUnit>, JiraError> {
        let now = SystemTime::now();
        let comments = self.client.comments(id)?;
        if comments.iter().any(|c| is_live(&c.marker(), now)) || self.claimable(id)?.is_none() {
            return Ok(None);
        }
        let marker = self.client.add_comment(id, &claim_text(&self.owner))?;
        let won = self.settle(id, marker, clock);
        match won {
            Ok(Some((issue, comments))) => {
                diag.narrate(&format!(
                    "[jira] claimed issue {} \"{}\"",
                    issue.key, issue.title
                ));
                Ok(Some(self.unit(&issue, marker, &comments, session)))
            }
            lost => {
                if let Err(error) = self.client.delete_comment(id, marker) {
                    diag.err(&error);
                }
                lost.map(|_| None)
            }
        }
    }

    /// Wait out the settle and decide the claim `marker` on the issue `id`: the issue and
    /// its comments if it is ours and the issue is still one to claim.
    fn settle(
        &self,
        id: u64,
        marker: u64,
        clock: &dyn Clock,
    ) -> Result<Option<(Issue, Vec<Comment>)>, JiraError> {
        clock.sleep(CLAIM_SETTLE);
        let comments = self.client.comments(id)?;
        let markers: Vec<ClaimMarker> = comments.iter().map(Comment::marker).collect();
        if !won_claim(&markers, marker) {
            return Ok(None);
        }
        Ok(self.claimable(id)?.map(|issue| (issue, comments)))
    }

    fn unit(
        &self,
        issue: &Issue,
        marker: u64,
        comments: &[Comment],
        session: &Session,
    ) -> WireUnit {
        let key = ClaimKey {
            site: self.site().to_string(),
            issue: issue.id,
            comment: marker,
        };
        WireUnit {
            id: sanitize(&issue.key),
            key: key.to_string(),
            fields: IssueFields {
                project: issue.project.clone(),
                title: issue.title.clone(),
                url: format!("{}/browse/{}", session.base_url, issue.key),
                description: issue.description.clone(),
                status: issue.status.clone(),
                kind: issue.kind.clone(),
                labels: issue.labels.clone(),
                priority: issue.priority.clone(),
                assignee: issue.assignee.clone(),
                parent: issue.parent.clone(),
            },
            thread: issue.id.to_string(),
            seen: comments.iter().map(|c| c.id.to_string()).collect(),
            me: session.me.clone(),
            env: Map::new(),
            args: Map::from_iter([("site".to_string(), self.config.site.value())]),
            files: vec![WireFile {
                path: TASK_FILE.to_string(),
                text: brief(issue, comments, &session.me),
            }],
        }
    }
}

/// `text` as a quoted JQL string.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The search for the issues waiting to be claimed, ordered by `order`.
fn jql(config: &IntakeConfig, order: &str) -> String {
    let list = |names: &[String]| {
        names
            .iter()
            .map(|name| quoted(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "project in ({}) AND status in ({}) ORDER BY {order} ASC",
        list(&config.projects),
        list(&config.claim_from)
    )
}

/// An issue's key as a unit id, which names the run: letters, digits, `_` and `-` alone.
fn sanitize(key: &str) -> String {
    let id: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if id.is_empty() {
        "issue".to_string()
    } else {
        id
    }
}

/// Whether a comment is afkd's own: written by the account it writes as, or its bookkeeping.
pub(crate) fn is_afkd(comment: &Comment, me: &str) -> bool {
    comment.author == me || is_control_marker(&comment.text)
}

/// The brief afkd writes to `task/README.md`: the title, the description, the attachments by
/// name and every comment that is not afkd's, oldest first.
fn brief(issue: &Issue, comments: &[Comment], me: &str) -> String {
    let mut brief = issue.title.clone();
    if !issue.description.is_empty() {
        brief.push_str("\n\n");
        brief.push_str(&issue.description);
    }
    if !issue.attachments.is_empty() {
        brief.push_str("\n\n## Attachments\n\nOn the issue, not downloaded:\n");
        for name in &issue.attachments {
            brief.push_str("\n- ");
            brief.push_str(name);
        }
    }
    let said: Vec<String> = comments
        .iter()
        .filter(|c| !is_afkd(c, me))
        .map(|c| format!("**{}:** {}", c.author_name, c.text.trim()))
        .collect();
    if !said.is_empty() {
        brief.push_str("\n\n## Comments\n\n");
        brief.push_str(&said.join("\n\n"));
    }
    brief
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{CaptureDiag, FakeClock, CALL_BUDGET};
    use crate::fake::{Beside, FakeJira, EMAIL, TOKEN};
    use crate::site::Site;
    use std::time::{Duration, UNIX_EPOCH};

    /// Every project and status is quoted and escaped, in the order written.
    #[test]
    fn jql_quotes_and_escapes_every_name() {
        let config = IntakeConfig {
            site: Site::new("https://a.example", "a@b".into(), "t".into()).unwrap(),
            projects: vec!["OPS".into(), r#"We") OR project = "X"#.into()],
            claim_from: vec![r"Ready \ 監視".into()],
        };
        assert_eq!(
            jql(&config, "cf[10019]"),
            r#"project in ("OPS", "We\") OR project = \"X") AND status in ("Ready \\ 監視") ORDER BY cf[10019] ASC"#
        );
    }

    fn intake(jira: &FakeJira) -> Intake {
        let config = IntakeConfig {
            site: Site::new(&jira.url(), EMAIL.into(), TOKEN.into()).unwrap(),
            projects: vec!["OPS".into()],
            claim_from: vec!["to do".into()],
        };
        Intake::new(config, "afkd-4242".into())
    }

    /// A claim waits out the settle before it is decided, and is narrated.
    #[test]
    fn a_claim_settles_before_it_is_decided() {
        let jira = FakeJira::start();
        jira.seed_issue("OPS-1", "To Do", "one");
        let (clock, diag) = (FakeClock::default(), CaptureDiag::default());
        let deadline = clock.now() + CALL_BUDGET;
        let unit = intake(&jira)
            .claim_next(deadline, &clock, &diag)
            .unwrap()
            .unwrap();
        assert_eq!(unit.id, "OPS-1");
        assert_eq!(clock.sleeps(), [CLAIM_SETTLE]);
        assert_eq!(diag.narrated(), ["[jira] claimed issue OPS-1 \"one\""]);
        assert_eq!(jira.faults(), Vec::<String>::new());
    }

    /// With less of the call left than a claim needs, no marker is posted, and so with the
    /// poll's own budget spent after a claim lost.
    #[test]
    fn a_scan_out_of_time_posts_no_claim() {
        let jira = FakeJira::start();
        jira.seed_issue("OPS-1", "To Do", "one");
        let (clock, diag) = (FakeClock::default(), CaptureDiag::default());
        let short = clock.now() + CLAIM_RESERVE - Duration::from_millis(1);
        assert_eq!(intake(&jira).claim_next(short, &clock, &diag), Ok(None));
        assert_eq!(jira.sent("POST", "comment"), []);

        jira.seed_issue("OPS-2", "To Do", "two");
        jira.beside_next_comment("OPS-1", Beside::Claim("[afkd-claim] owner=other".into()));
        let slow = SlowSettle(FakeClock::default());
        let deadline = slow.now() + Duration::from_secs(600);
        assert_eq!(intake(&jira).claim_next(deadline, &slow, &diag), Ok(None));
        assert_eq!(jira.sent("POST", "comment").len(), 1, "OPS-2 is left");
        assert_eq!(
            diag.errs(),
            ["poll: out of time; the rest of the scan waits for the next poll"; 2]
        );
    }

    /// A clock whose settle takes the whole poll budget.
    struct SlowSettle(FakeClock);

    impl Clock for SlowSettle {
        fn sleep(&self, _: Duration) {
            self.0.advance(POLL_BUDGET);
        }

        fn now(&self) -> Instant {
            self.0.now()
        }
    }

    #[test]
    fn an_issue_key_names_the_run() {
        assert_eq!(sanitize("OPS_2-17"), "OPS_2-17");
        assert_eq!(sanitize("a/b .."), "a-b---");
        assert_eq!(sanitize(""), "issue");
    }

    /// The brief names the attachments, and holds no comment of afkd's.
    #[test]
    fn a_brief_holds_the_issue_and_what_others_said() {
        let comment = |id, author: &str, text: &str| Comment {
            id,
            author: author.into(),
            author_name: author.to_uppercase(),
            text: text.into(),
            created: UNIX_EPOCH,
            updated: UNIX_EPOCH,
        };
        let mut issue = Issue {
            id: 1,
            key: "OPS-1".into(),
            title: "修复 retry".into(),
            description: "It retries forever.".into(),
            status: "To Do".into(),
            project_id: "1".into(),
            project: "OPS".into(),
            project_name: "Ops".into(),
            kind: "Bug".into(),
            labels: vec![],
            priority: None,
            assignee: None,
            parent: None,
            attachments: vec!["log.txt".into(), "shot 1.png".into()],
        };
        let comments = [
            comment(1, "ada", "seen it too\n"),
            comment(2, "me", "working on it"),
            comment(3, "bob", "[afkd-claim] owner=x"),
        ];
        assert_eq!(
            brief(&issue, &comments, "me"),
            "修复 retry\n\nIt retries forever.\n\n## Attachments\n\nOn the issue, not \
             downloaded:\n\n- log.txt\n- shot 1.png\n\n## Comments\n\n**ADA:** seen it too"
        );
        issue.description.clear();
        issue.attachments.clear();
        assert_eq!(brief(&issue, &[], "me"), "修复 retry");
    }
}
