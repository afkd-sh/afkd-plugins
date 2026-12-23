//! The HTTP spine the Jira client rides: the pooled agent, the call deadline every request is
//! clipped to, and one request that hands back the status, the `Retry-After` and the body
//! whatever the status was.
//!
//! The agent and its expiry, and the deadline, are `@afkd/linear`'s: afkd ends the service
//! when a call misses its reply, so while a call is under way every request's global timeout
//! is clipped to what is left of [`CALL_BUDGET`], and once it is gone no request is sent. A
//! redirect never carries the `Authorization` header on (ureq's default).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

use crate::common::{lock, CALL_BUDGET};
use crate::error::JiraError;
use crate::site::Site;

/// How long a request waits to establish a connection before giving up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a request waits for the response (read/write) before giving up.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle longer than this and the pooled sockets are assumed stale.
const AGENT_MAX_IDLE: Duration = Duration::from_secs(60);

/// And never hand out one generation's sockets longer than this, however busy it is.
const AGENT_MAX_AGE: Duration = Duration::from_secs(300);

/// The `Authorization` header Jira takes an account's API token in.
fn basic_auth(email: &str, token: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{email}:{token}")))
}

/// What a request sends.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Method<'a> {
    /// A `GET` with these query parameters.
    Get(&'a [(&'a str, &'a str)]),
    /// A `DELETE`.
    Delete,
    /// A `POST` of a JSON body.
    Post(&'a [u8]),
    /// A `PUT` of a JSON body.
    Put(&'a [u8]),
    /// A `POST` of a `multipart/form-data` body, with the header Jira takes an upload with.
    Upload {
        /// The body's content type, naming its boundary.
        content_type: &'a str,
        /// The body.
        body: &'a [u8],
    },
}

/// What a request came back with: its status, the wait a `Retry-After` header asked for, and
/// its body as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) retry_after: Option<Duration>,
    pub(crate) body: String,
}

/// One generation of the client's agent: the agent itself plus the two instants the recycle
/// rule reads.
struct Generation {
    agent: ureq::Agent,
    created: Instant,
    last_used: Instant,
}

/// Whether a generation must be rebuilt: idle past [`AGENT_MAX_IDLE`], or alive past
/// [`AGENT_MAX_AGE`] however busy it has been.
fn agent_expired(created: Instant, last_used: Instant, now: Instant) -> bool {
    now.duration_since(last_used) > AGENT_MAX_IDLE || now.duration_since(created) > AGENT_MAX_AGE
}

/// One pooled agent that reads a 4xx or 5xx as an answer, so its body reaches the caller.
/// The global timeout is measured from the request's start, so a recycled connection to a
/// peer that went silent cannot park the call.
fn build_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_send_request(Some(READ_TIMEOUT))
        .timeout_send_body(Some(READ_TIMEOUT))
        .timeout_recv_response(Some(READ_TIMEOUT))
        .timeout_recv_body(Some(READ_TIMEOUT))
        .timeout_global(Some(CONNECT_TIMEOUT + READ_TIMEOUT))
        .max_idle_age(AGENT_MAX_IDLE)
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// `request` with its global timeout clipped to `budget`, if there is one.
fn clipped<B>(
    request: ureq::RequestBuilder<B>,
    budget: Option<Duration>,
) -> ureq::RequestBuilder<B> {
    match budget {
        Some(global) => request.config().timeout_global(Some(global)).build(),
        None => request,
    }
}

/// An HTTP client bound to one site and one account.
pub(crate) struct Http {
    base: String,
    authorization: String,
    /// The current agent generation, built on first use.
    agent: Mutex<Option<Generation>>,
    /// The current call's deadline, `None` between calls.
    deadline: Mutex<Option<Instant>>,
}

impl Http {
    /// A client reaching `site` as its account.
    pub(crate) fn new(site: &Site) -> Self {
        Self {
            base: site.url().to_string(),
            authorization: basic_auth(site.email(), site.token()),
            agent: Mutex::new(None),
            deadline: Mutex::new(None),
        }
    }

    /// Set (or, with `None`, clear) the current call's deadline, which every request sent
    /// until the next set is clipped to.
    pub(crate) fn set_deadline(&self, deadline: Option<Instant>) {
        *lock(&self.deadline) = deadline;
    }

    /// What is left of the current call's deadline now: `None` outside a call.
    pub(crate) fn time_left(&self) -> Option<Duration> {
        lock(&self.deadline).map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    /// The global timeout the next request gets: `None` outside a call, else the request's
    /// own or what is left of the call, whichever is shorter. A call with nothing left sends
    /// nothing.
    fn request_budget(&self, stage: &'static str) -> Result<Option<Duration>, JiraError> {
        match self.time_left() {
            None => Ok(None),
            Some(Duration::ZERO) => Err(JiraError::Transport {
                stage,
                reason: format!("the call's {}s budget ran out", CALL_BUDGET.as_secs()),
            }),
            Some(left) => Ok(Some(left.min(CONNECT_TIMEOUT + READ_TIMEOUT))),
        }
    }

    /// The agent for the next request, rebuilt past either expiry bound and stamped as used.
    fn agent(&self) -> ureq::Agent {
        let mut slot = lock(&self.agent);
        let now = Instant::now();
        let generation = match slot.take() {
            Some(g) if !agent_expired(g.created, g.last_used, now) => g,
            _ => Generation {
                agent: build_agent(),
                created: now,
                last_used: now,
            },
        };
        let agent = generation.agent.clone();
        *slot = Some(Generation {
            last_used: now,
            ..generation
        });
        agent
    }

    /// Send `method` to `path`, which follows the site's url, and read the reply whatever
    /// its status.
    ///
    /// # Errors
    ///
    /// Returns [`JiraError::Transport`] when no response came, and [`JiraError::Decode`]
    /// when its body was cut off.
    pub(crate) fn send(
        &self,
        stage: &'static str,
        method: Method<'_>,
        path: &str,
    ) -> Result<Reply, JiraError> {
        let url = format!("{}{path}", self.base);
        let agent = self.agent();
        let budget = self.request_budget(stage)?;
        let auth = self.authorization.as_str();
        let sent = match method {
            Method::Get(query) => {
                let mut request = agent
                    .get(&url)
                    .header("Authorization", auth)
                    .header("Accept", "application/json");
                for (name, value) in query {
                    request = request.query(*name, *value);
                }
                clipped(request, budget).call()
            }
            Method::Delete => {
                let request = agent.delete(&url).header("Authorization", auth);
                clipped(request, budget).call()
            }
            Method::Post(body) | Method::Put(body) => {
                let request = match method {
                    Method::Put(_) => agent.put(&url),
                    _ => agent.post(&url),
                };
                let request = request
                    .header("Authorization", auth)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                clipped(request, budget).send(body)
            }
            Method::Upload { content_type, body } => {
                let request = agent
                    .post(&url)
                    .header("Authorization", auth)
                    .header("Accept", "application/json")
                    .header("Content-Type", content_type)
                    .header("X-Atlassian-Token", "no-check");
                clipped(request, budget).send(body)
            }
        };
        let mut response = sent.map_err(|e| JiraError::Transport {
            stage,
            reason: transport_reason(&e),
        })?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| JiraError::Decode {
                stage,
                reason: transport_reason(&e),
            })?;
        Ok(Reply {
            status,
            retry_after,
            body,
        })
    }
}

/// A `Retry-After` header's wait, in the delta-seconds form Jira sends. Anything else reads
/// as no wait asked for.
fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse().ok().map(Duration::from_secs)
}

/// A failure's reason, built **without** the request URL: the two ureq variants whose
/// `Display` renders it are answered with a fixed string.
fn transport_reason(e: &ureq::Error) -> String {
    match e {
        ureq::Error::BadUri(_) => "bad uri".to_string(),
        ureq::Error::RequireHttpsOnly(_) => "https required".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn http(url: &str) -> Http {
        let site = Site::new(url, "ada@acme.example".into(), "SECRET-9c1e".into());
        Http::new(&site.unwrap())
    }

    /// The header is the base64 of the UTF-8 bytes of `email:token`.
    #[test]
    fn basic_auth_encodes_the_utf8_bytes() {
        assert_eq!(
            basic_auth("a@b.example", "t0k"),
            "Basic YUBiLmV4YW1wbGU6dDBr"
        );
        assert_eq!(
            basic_auth("ädä@監視.example", "tök🚨"),
            "Basic w6Rkw6RA55uj6KaWLmV4YW1wbGU6dMO2a/Cfmqg="
        );
    }

    /// An `https` request reaches TLS: a listener that closes is a transport error, not a
    /// missing-provider panic, and its message holds no token.
    #[test]
    fn an_https_request_that_fails_is_a_transport_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let error = http(&format!("https://127.0.0.1:{port}"))
            .send("read account", Method::Get(&[]), "/rest/api/3/myself")
            .unwrap_err();
        server.join().unwrap();
        assert!(matches!(error, JiraError::Transport { .. }), "{error}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(!shown.contains("myself"), "{shown}");
    }

    /// A spent call deadline sends nothing, and says which budget ran out.
    #[test]
    fn a_spent_call_deadline_sends_nothing() {
        let http = http("http://127.0.0.1:9");
        assert_eq!(http.time_left(), None);
        http.set_deadline(Some(Instant::now() + Duration::from_secs(30)));
        let left = http.time_left().unwrap();
        assert!(left <= Duration::from_secs(30) && left > Duration::from_secs(29));
        http.set_deadline(Some(Instant::now()));
        let error = http
            .send("post comment", Method::Post(b"{}"), "/x")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "jira post comment: no response (the call's 45s budget ran out)"
        );
    }

    /// The recycle policy over its two bounds, each at and past its edge.
    #[test]
    fn an_agent_expires_when_idle_or_old() {
        let born = Instant::now();
        let at = |secs: u64| born + Duration::from_secs(secs);
        assert!(!agent_expired(born, at(0), at(60)));
        assert!(agent_expired(born, at(0), at(61)));
        assert!(!agent_expired(born, at(299), at(300)));
        assert!(agent_expired(born, at(300), at(301)));
    }

    /// Delta-seconds are read, padded or not; a date or a fraction is no wait at all.
    #[test]
    fn retry_after_reads_delta_seconds_only() {
        assert_eq!(parse_retry_after("7"), Some(Duration::from_secs(7)));
        assert_eq!(parse_retry_after(" 60 "), Some(Duration::from_secs(60)));
        for other in ["Wed, 21 Oct 2026 07:28:00 GMT", "-1", "1.5", ""] {
            assert_eq!(parse_retry_after(other), None, "{other}");
        }
    }

    /// Neither URL-bearing variant renders its URI.
    #[test]
    fn a_transport_reason_never_renders_the_uri() {
        let uri = "http://127.0.0.1:1/x?SECRET";
        for e in [
            ureq::Error::BadUri(uri.to_string()),
            ureq::Error::RequireHttpsOnly(uri.to_string()),
        ] {
            let reason = transport_reason(&e);
            assert!(!reason.contains("SECRET"), "{reason}");
        }
    }
}
