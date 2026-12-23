//! The `jira.Site` a service and a call reach Jira Cloud with, and the one rule a site's url
//! is read by.
//!
//! A site's url is written one of two ways. An API token without scopes goes to the site
//! itself, `https://<site>`; a scoped one goes to Atlassian's gateway,
//! `https://api.atlassian.com/ex/jira/<cloudId>`. The url as normalised here is part of every
//! claim key, so two spellings of one site are one, and two cloud ids on one host are two.

use std::net::Ipv4Addr;

use serde_json::{json, Value};

/// The host a scoped API token is sent to.
const GATEWAY: &str = "api.atlassian.com";

/// The path of a site behind the gateway, before its cloud id.
const GATEWAY_PATH: &str = "/ex/jira/";

/// A Jira Cloud site and the account that reaches it.
///
/// `Debug` is **hand-written** so the token reaches no diagnostic.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Site {
    url: String,
    email: String,
    token: String,
}

impl std::fmt::Debug for Site {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Site")
            .field("url", &self.url)
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

impl Site {
    /// The site at `url`, reached as `email` with its API `token`.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with `url`, worded to follow "the url".
    pub(crate) fn new(url: &str, email: String, token: String) -> Result<Self, &'static str> {
        Ok(Self {
            url: site_url(url)?,
            email,
            token,
        })
    }

    /// The site `action`'s argument `site` writes, an empty string as unset as `nil` is.
    ///
    /// # Errors
    ///
    /// Returns the sentence that refuses it: an argument that is no `jira.Site`, a field left
    /// unset, or a url that is not a site's.
    pub(crate) fn from_arg(action: &str, site: Option<&Value>) -> Result<Self, String> {
        let not_one = || format!("{action}: parameter site must be a jira.Site");
        let Some(Value::Object(site)) = site else {
            return Err(not_one());
        };
        let field = |name: &str| match site.get(name) {
            Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
            None | Some(Value::Null | Value::String(_)) => {
                Err(format!("{action}: the jira.Site sets no {name}"))
            }
            Some(_) => Err(not_one()),
        };
        Self::new(&field("url")?, field("email")?, field("token")?)
            .map_err(|problem| format!("{action}: the jira.Site's url {problem}"))
    }

    /// The `jira.Site` the slots are passed.
    pub(crate) fn value(&self) -> Value {
        json!({ "url": self.url, "email": self.email, "token": self.token })
    }

    /// The site's url as normalised, with no trailing `/`.
    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// The account's email address.
    pub(crate) fn email(&self) -> &str {
        &self.email
    }

    /// The account's API token.
    pub(crate) fn token(&self) -> &str {
        &self.token
    }
}

/// The site url `text` writes: its scheme and host lowercased and its trailing `/` trimmed.
///
/// # Errors
///
/// Returns what is wrong with it, worded to follow "the url". No part of `text` is repeated,
/// since a url written wrongly may hold a password.
fn site_url(text: &str) -> Result<String, &'static str> {
    const NO_SCHEME: &str = "must start with `https://`";
    const NO_HOST: &str = "names no host";
    let (scheme, rest) = text.trim().split_once("://").ok_or(NO_SCHEME)?;
    let scheme = scheme.to_ascii_lowercase();
    if rest.contains(['?', '#']) {
        return Err("must not hold a query or a fragment");
    }
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if authority.contains('@') {
        return Err(
            "must not hold a user name or password; write the account in `email` and \
                    `token`",
        );
    }
    let authority = authority.to_ascii_lowercase();
    let host = host_of(&authority).ok_or(NO_HOST)?;
    match scheme.as_str() {
        "https" => {}
        "http" if is_loopback(host) => {}
        "http" => return Err("must be `https`; plain `http` is taken to a loopback address alone"),
        _ => return Err(NO_SCHEME),
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        if host.trim_end_matches('.') == GATEWAY {
            return Err("needs `/ex/jira/<cloudId>` after `api.atlassian.com`");
        }
    } else if !path.strip_prefix(GATEWAY_PATH).is_some_and(is_cloud_id) {
        return Err("takes no path but `/ex/jira/<cloudId>`; write the site's root");
    }
    Ok(format!("{scheme}://{authority}{path}"))
}

/// The host of `authority`, a `host` or a `host:port`, an IPv6 address in its brackets:
/// `None` when it is neither.
fn host_of(authority: &str) -> Option<&str> {
    let (host, port) = if authority.starts_with('[') {
        let (host, port) = authority.split_at(authority.find(']')? + 1);
        match port {
            "" => (host, None),
            port => (host, Some(port.strip_prefix(':')?)),
        }
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return None;
    }
    let named = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':');
    (!host.is_empty() && host.chars().all(named)).then_some(host)
}

/// Whether `host` is this machine's own, where a stand-in for Jira may be reached in the
/// clear.
fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host == "[::1]"
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether `id` reads as a cloud id: a uuid, so letters, digits and `-`.
fn is_cloud_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::intake_config;

    /// A url as written, and what it reads as.
    const ACCEPTED: &[(&str, &str)] = &[
        ("https://acme.atlassian.net", "https://acme.atlassian.net"),
        ("https://acme.atlassian.net/", "https://acme.atlassian.net"),
        ("HTTPS://Acme.Atlassian.NET//", "https://acme.atlassian.net"),
        (
            " https://acme.atlassian.net\n",
            "https://acme.atlassian.net",
        ),
        (
            "https://jira.acme.example:8443",
            "https://jira.acme.example:8443",
        ),
        (
            "https://API.atlassian.com/ex/jira/11223344-a1b2-3b33-c444-def123456789/",
            "https://api.atlassian.com/ex/jira/11223344-a1b2-3b33-c444-def123456789",
        ),
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
        ("http://localhost:8080/", "http://localhost:8080"),
        ("http://[::1]:8080", "http://[::1]:8080"),
        (
            "http://127.0.0.1:8080/ex/jira/abc-1",
            "http://127.0.0.1:8080/ex/jira/abc-1",
        ),
    ];

    /// A url that is refused, and what is said of it.
    const REFUSED: &[(&str, &str)] = &[
        ("acme.atlassian.net", "must start with `https://`"),
        ("ftp://acme.atlassian.net", "must start with `https://`"),
        (
            "http://acme.atlassian.net",
            "must be `https`; plain `http` is taken to a loopback address alone",
        ),
        (
            "http://127.0.0.1.acme.example",
            "must be `https`; plain `http` is taken to a loopback address alone",
        ),
        ("https://", "names no host"),
        ("https://:443", "names no host"),
        ("https://acme.atlassian.net:x", "names no host"),
        ("https://acme atlassian.net", "names no host"),
        (
            "https://ada:SECRET@acme.example",
            "must not hold a user name or password; write the account in `email` and `token`",
        ),
        (
            "https://acme.atlassian.net?a=1",
            "must not hold a query or a fragment",
        ),
        (
            "https://acme.atlassian.net/#x",
            "must not hold a query or a fragment",
        ),
        (
            "https://api.atlassian.com",
            "needs `/ex/jira/<cloudId>` after `api.atlassian.com`",
        ),
        (
            "https://api.atlassian.com./",
            "needs `/ex/jira/<cloudId>` after `api.atlassian.com`",
        ),
        (
            "https://acme.atlassian.net/jira",
            "takes no path but `/ex/jira/<cloudId>`; write the site's root",
        ),
        (
            "https://api.atlassian.com/ex/jira/",
            "takes no path but `/ex/jira/<cloudId>`; write the site's root",
        ),
        (
            "https://api.atlassian.com/ex/jira/abc/rest/api/3",
            "takes no path but `/ex/jira/<cloudId>`; write the site's root",
        ),
        (
            "https://api.atlassian.com/ex/confluence/abc",
            "takes no path but `/ex/jira/<cloudId>`; write the site's root",
        ),
    ];

    fn site(url: &str) -> Value {
        json!({ "url": url, "email": "ada@acme.example", "token": "t0ken" })
    }

    fn settings(url: &str) -> Value {
        json!({ "url": url, "email": "ada@acme.example", "token": "t0ken",
                "project": ["OPS"], "claim_from": ["To Do"] })
    }

    /// Each accepted url reads the same from a `jira.Site` and from a service's settings.
    #[test]
    fn a_site_url_is_normalised_at_both_entrances() {
        for (written, read) in ACCEPTED {
            let from_arg = Site::from_arg("move_issue", Some(&site(written)));
            assert_eq!(
                from_arg.as_ref().map(Site::url),
                Ok(*read),
                "{written} in a jira.Site"
            );
            let armed = intake_config(&settings(written)).map(|config| config.site.value());
            assert_eq!(
                armed.map(|value| value["url"].clone()),
                Ok(json!(read)),
                "{written} in the settings"
            );
        }
    }

    /// Each refused url is refused at both entrances, in a sentence that repeats none of it.
    #[test]
    fn a_url_that_is_no_site_is_refused_at_both_entrances() {
        for (written, problem) in REFUSED {
            assert_eq!(
                Site::from_arg("move_issue", Some(&site(written))),
                Err(format!("move_issue: the jira.Site's url {problem}")),
                "{written}"
            );
            assert_eq!(
                intake_config(&settings(written)).map_err(|e| e.to_string()),
                Err(format!("setting `url`: the url {problem}")),
                "{written}"
            );
            assert!(!problem.contains("SECRET"));
        }
    }

    /// An argument that is no struct, or leaves a field unset, is refused by name.
    #[test]
    fn a_site_argument_sets_every_field() {
        let read = |site: Value| Site::from_arg("create_comment", Some(&site));
        let not_one = "create_comment: parameter site must be a jira.Site";
        for (value, refusal) in [
            (json!("https://acme.atlassian.net"), not_one),
            (json!({ "url": 7 }), not_one),
            (json!({}), "create_comment: the jira.Site sets no url"),
            (
                json!({ "url": "https://acme.atlassian.net", "email": "" }),
                "create_comment: the jira.Site sets no email",
            ),
            (
                json!({ "url": "https://acme.atlassian.net", "email": "a@b", "token": null }),
                "create_comment: the jira.Site sets no token",
            ),
        ] {
            assert_eq!(read(value.clone()), Err(refusal.to_string()), "{value}");
        }
        assert_eq!(
            Site::from_arg("move_issue", None),
            Err("move_issue: parameter site must be a jira.Site".to_string())
        );
    }

    /// The token is in neither `Debug` nor a refusal.
    #[test]
    fn debug_prints_no_token() {
        let mut value = site("https://acme.atlassian.net");
        value["token"] = json!("SECRET-9c1e");
        let shown = format!("{:?}", Site::from_arg("me", Some(&value)).unwrap());
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("https://acme.atlassian.net"), "{shown}");
        value["url"] = json!("nope");
        let refusal = Site::from_arg("me", Some(&value)).unwrap_err();
        assert!(!refusal.contains("SECRET"), "{refusal}");
    }
}
