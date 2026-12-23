//! What can go wrong reaching Jira: no answer, a refusal, or an answer that does not read.
//!
//! Every message names the step that failed and never the URL or the credential, since it is
//! logged and handed to whoever called.

use std::time::Duration;

/// A request to Jira that did not do what it was sent for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JiraError {
    /// No answer came back: the connection failed, timed out, or the call's budget ran out.
    Transport {
        /// The step that was under way.
        stage: &'static str,
        /// Why, without the URL.
        reason: String,
    },
    /// Jira answered with a status that is not success.
    Status {
        /// The step that was under way.
        stage: &'static str,
        /// The HTTP status.
        status: u16,
        /// The wait a `Retry-After` header asked for.
        retry_after: Option<Duration>,
        /// What the reply's body said, when it said anything.
        message: Option<String>,
    },
    /// Jira answered with success, and the body did not read as the reply it should be.
    Decode {
        /// The step that was under way.
        stage: &'static str,
        /// What did not read.
        reason: String,
    },
}

impl JiraError {
    /// The HTTP status Jira answered with, if it refused.
    pub(crate) fn status(&self) -> Option<u16> {
        match self {
            JiraError::Status { status, .. } => Some(*status),
            JiraError::Transport { .. } | JiraError::Decode { .. } => None,
        }
    }

    /// The wait Jira asked for before the next request.
    pub(crate) fn retry_after(&self) -> Option<Duration> {
        match self {
            JiraError::Status { retry_after, .. } => *retry_after,
            JiraError::Transport { .. } | JiraError::Decode { .. } => None,
        }
    }

    /// Whether the same request may succeed later: no answer, a 429 or a 5xx.
    pub(crate) fn transient(&self) -> bool {
        match self {
            JiraError::Transport { .. } => true,
            JiraError::Status { status, .. } => *status == 429 || (500..600).contains(status),
            JiraError::Decode { .. } => false,
        }
    }
}

impl std::fmt::Display for JiraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JiraError::Transport { stage, reason } => {
                write!(f, "jira {stage}: no response ({reason})")
            }
            JiraError::Status {
                stage,
                status,
                message,
                ..
            } => {
                write!(f, "jira {stage}: answered {status}")?;
                match message {
                    Some(message) => write!(f, ": {message}"),
                    None => Ok(()),
                }
            }
            JiraError::Decode { stage, reason } => {
                write!(f, "jira {stage}: unreadable reply ({reason})")
            }
        }
    }
}

impl std::error::Error for JiraError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16) -> JiraError {
        JiraError::Status {
            stage: "read issue",
            status,
            retry_after: Some(Duration::from_secs(3)),
            message: None,
        }
    }

    /// No answer, a 429 and a 5xx may succeed later; any other refusal and an unreadable
    /// reply will not.
    #[test]
    fn only_an_outage_or_a_rate_limit_is_transient() {
        let transport = JiraError::Transport {
            stage: "read issue",
            reason: "io: refused".into(),
        };
        assert!(transport.transient());
        for code in [429, 500, 502, 503, 599] {
            assert!(status(code).transient(), "{code}");
        }
        for code in [400, 401, 403, 404, 409, 413, 600] {
            assert!(!status(code).transient(), "{code}");
        }
        let decode = JiraError::Decode {
            stage: "read issue",
            reason: "not JSON".into(),
        };
        assert!(!decode.transient());
        assert_eq!(status(429).retry_after(), Some(Duration::from_secs(3)));
        assert_eq!(status(404).status(), Some(404));
        assert_eq!(transport.status(), None);
        assert_eq!(decode.retry_after(), None);
    }

    /// Each form names its step, and a refusal what Jira said.
    #[test]
    fn an_error_names_its_step() {
        assert_eq!(status(404).to_string(), "jira read issue: answered 404");
        let said = JiraError::Status {
            stage: "move issue",
            status: 400,
            retry_after: None,
            message: Some("Field 'resolution' is required".into()),
        };
        assert_eq!(
            said.to_string(),
            "jira move issue: answered 400: Field 'resolution' is required"
        );
    }
}
