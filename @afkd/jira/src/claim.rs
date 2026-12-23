//! The **claim decision**: the race-safe way two afkd instances agree on which of them owns
//! a shared issue, as pure functions over the marker comments they both read.
//!
//! The scheme is `@afkd/linear`'s: write a marker into the issue's comments, wait
//! [`CLAIM_SETTLE`] so a rival's marker has time to become visible, re-read them, and win iff
//! a pure function of that shared list names you. Its texts are the siblings' byte for byte,
//! and Jira hands a comment back as written, so no escaping is undone.

use std::time::{Duration, SystemTime};

/// Marker prefix on a claim comment (the lightweight lock).
pub(crate) const CLAIM_MARKER: &str = "[afkd-claim]";

/// The prefix every comment of afkd's bookkeeping opens on.
const AFKD_MARK: &str = "[afkd-";

/// The prefix of every claim key.
const KEY_PREFIX: &str = "jira:";

/// A claim's lifetime, measured from its **last renewal**: afkd renews a live run's claim
/// every five minutes, so this only says how long a dead run's marker keeps others out.
pub(crate) const CLAIM_LIFETIME: Duration = Duration::from_secs(3600);

/// The settle period waited after posting a claim before re-reading, so a rival's
/// concurrently-posted marker is visible in the read the winner is computed from.
pub(crate) const CLAIM_SETTLE: Duration = Duration::from_secs(3);

/// One comment as the claim decision sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaimMarker {
    /// The comment's id, which Jira counts up.
    pub(crate) id: u64,
    /// When the comment was posted: the **order** half, which an edit never moves.
    pub(crate) posted_at: SystemTime,
    /// When it was last edited: the **liveness** half, which each renewal moves forward.
    pub(crate) renewed_at: SystemTime,
    /// The comment's text.
    pub(crate) text: String,
}

/// The text of a claim comment carrying `owner`'s identity.
pub(crate) fn claim_text(owner: &str) -> String {
    format!("{CLAIM_MARKER} owner={owner}")
}

/// The text of a claim comment's `renewal`th renewal, still a claim. The counter is in the
/// body so that the edit always changes the comment, and so moves its last-edited time.
pub(crate) fn claim_renewal_text(owner: &str, renewal: u64) -> String {
    format!("{} renewal={renewal}", claim_text(owner))
}

/// Whether a comment's text is a claim comment.
pub(crate) fn is_claim(text: &str) -> bool {
    text.trim_start().starts_with(CLAIM_MARKER)
}

/// Whether a comment's text is afkd's bookkeeping, which nothing else writes and no one says.
pub(crate) fn is_control_marker(text: &str) -> bool {
    text.trim_start().starts_with(AFKD_MARK)
}

/// Whether `marker` is a claim still held at `now`, up to and including its lifetime.
pub(crate) fn is_live(marker: &ClaimMarker, now: SystemTime) -> bool {
    is_claim(&marker.text)
        && now
            .duration_since(marker.renewed_at)
            .map_or(true, |age| age <= CLAIM_LIFETIME)
}

/// Whether our claim `mine` is the unique minimum among still-live claims under the total
/// order `(posted_at, id)`. Liveness is judged at our own claim's post time, so no local
/// clock is trusted. A list our claim is not in is no win.
pub(crate) fn won_claim(markers: &[ClaimMarker], mine: u64) -> bool {
    let Some(ours) = markers.iter().find(|m| m.id == mine && is_claim(&m.text)) else {
        return false;
    };
    !markers.iter().any(|rival| {
        (rival.posted_at, rival.id) < (ours.posted_at, ours.id) && is_live(rival, ours.posted_at)
    })
}

/// What a claim's key names: the site, the issue and the marker comment on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaimKey {
    /// The site's whole url, path included, so two cloud ids on one host are two sites.
    pub(crate) site: String,
    /// The issue's id.
    pub(crate) issue: u64,
    /// The marker comment's id.
    pub(crate) comment: u64,
}

impl ClaimKey {
    /// The key a `key` string holds, or `None` for any other text.
    pub(crate) fn parse(key: &str) -> Option<Self> {
        let (rest, comment) = key.strip_prefix(KEY_PREFIX)?.rsplit_once('#')?;
        let (site, issue) = rest.rsplit_once('/')?;
        Some(Self {
            site: (!site.is_empty()).then(|| site.to_string())?,
            issue: issue.parse().ok()?,
            comment: comment.parse().ok()?,
        })
    }
}

impl std::fmt::Display for ClaimKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{KEY_PREFIX}{}/{}#{}",
            self.site, self.issue, self.comment
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    /// A claim posted `secs` after the epoch, decades from any wall clock.
    fn claim(id: u64, secs: u64) -> ClaimMarker {
        ClaimMarker {
            id,
            posted_at: UNIX_EPOCH + Duration::from_secs(secs),
            renewed_at: UNIX_EPOCH + Duration::from_secs(secs),
            text: claim_text("afkd-1"),
        }
    }

    #[test]
    fn the_marker_texts_are_the_siblings() {
        assert_eq!(claim_text("afkd-4242"), "[afkd-claim] owner=afkd-4242");
        assert_eq!(
            claim_renewal_text("afkd-4242", 3),
            "[afkd-claim] owner=afkd-4242 renewal=3"
        );
        assert!(is_claim("  \n[afkd-claim] owner=x"));
        assert!(!is_claim("see [afkd-claim] above"));
        assert!(!is_claim("[afkd-ran] owner=x"));
        assert!(is_control_marker("[afkd-ran] owner=x"));
        assert!(!is_control_marker("[afkd] a word on afkd"));
    }

    /// Of claims racing, exactly the first posted wins, ids breaking a tie by number.
    #[test]
    fn a_race_has_one_winner() {
        let markers = [claim(1000, 100), claim(999, 100), claim(5, 101)];
        let winners: Vec<u64> = markers
            .iter()
            .map(|m| m.id)
            .filter(|id| won_claim(&markers, *id))
            .collect();
        assert_eq!(winners, [999], "999 is before 1000 as a number");
        assert!(!won_claim(&markers, 7), "a claim not in the list");
    }

    /// A claim blocks up to its lifetime past its last renewal, and no longer.
    #[test]
    fn a_claim_expires_an_hour_after_its_last_renewal() {
        let base = 100_000;
        let hour = CLAIM_LIFETIME.as_secs();
        let mine = claim(9, base);
        let at_the_bound = claim(1, base - hour);
        assert!(!won_claim(&[at_the_bound, mine.clone()], 9));
        let past = claim(1, base - hour - 1);
        assert!(won_claim(&[past.clone(), mine.clone()], 9));
        let renewed = ClaimMarker {
            renewed_at: UNIX_EPOCH + Duration::from_secs(base - 60),
            ..past
        };
        assert!(!won_claim(&[renewed, mine.clone()], 9));
        let spoken = ClaimMarker {
            text: "[afkd-ran] owner=x".into(),
            ..claim(1, base)
        };
        assert!(won_claim(&[spoken, mine.clone()], 9));
        let ahead = claim(1, base + 10);
        assert!(is_live(&ahead, mine.posted_at), "renewed after now is live");
    }

    /// A key reads back as what made it, and two cloud ids on the gateway give keys that
    /// name different sites.
    #[test]
    fn a_key_round_trips_with_the_whole_site() {
        let key = |cloud: &str| ClaimKey {
            site: format!("https://api.atlassian.com/ex/jira/{cloud}"),
            issue: 10001,
            comment: 10007,
        };
        let text = key("aaa").to_string();
        assert_eq!(
            text,
            "jira:https://api.atlassian.com/ex/jira/aaa/10001#10007"
        );
        assert_eq!(ClaimKey::parse(&text), Some(key("aaa")));
        assert_ne!(key("aaa"), key("bbb"));
        assert_ne!(key("aaa").to_string(), key("bbb").to_string());
        for other in [
            "",
            "jira:10001#10007",
            "jira:/10001#10007",
            "jira:https://a.example/x#10007",
            "jira:https://a.example/10001",
            "linear:https://a.example/10001#1",
        ] {
            assert_eq!(ClaimKey::parse(other), None, "{other}");
        }
    }
}
