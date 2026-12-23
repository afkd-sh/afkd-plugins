//! Read the `issue` kind's settings block, as afkd lowers it to JSON in `hello`, into an
//! [`IntakeConfig`].
//!
//! afkd has already typed the block against the manifest: every key is one the kind declares,
//! the required ones are present, and each value is of its declared type. What is left here is
//! the part a manifest cannot say: a value or a list that names nothing, and a url that is no
//! site's. A value is a string, `nil` is `null`, and a `list[…]` is an array of its items.

use serde_json::{Map, Value};

use crate::site::Site;

/// A validated `issue` trigger configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IntakeConfig {
    /// The site and the account issues are claimed with.
    pub(crate) site: Site,
    /// The projects issues are claimed from, by key, in the order written; never empty.
    pub(crate) projects: Vec<String>,
    /// The statuses new issues are claimed from, by name, in the order written; never empty.
    pub(crate) claim_from: Vec<String>,
}

/// A setting afkd let through that this kind cannot use: the key it is about, and the
/// problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingsError {
    key: &'static str,
    problem: String,
}

impl SettingsError {
    fn new(key: &'static str, problem: impl Into<String>) -> Self {
        Self {
            key,
            problem: problem.into(),
        }
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "setting `{}`: {}", self.key, self.problem)
    }
}

/// One setting as the manifest declares it: its name, its `type`, and its other keys with
/// their values as the manifest spells them (`("required", "true")`).
#[cfg(test)]
pub(crate) type Declared = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The `issue` kind's settings as the manifest declares them, in its order: what
/// `manifest.rs`'s test holds `afkd-plugin.toml` to, so the two cannot drift apart.
#[cfg(test)]
pub(crate) const SETTINGS: &[Declared] = &[
    ("url", "str", &[("required", "true")]),
    ("email", "str", &[("required", "true")]),
    ("token", "str", &[("required", "true")]),
    ("project", "list[str]", &[("required", "true")]),
    ("claim_from", "list[str]", &[("required", "true")]),
];

/// Read the lowered `settings`, or report the first setting it cannot use.
///
/// # Errors
///
/// Returns the setting that is missing, empty or not its type, or the url that is no site's.
pub(crate) fn intake_config(settings: &Value) -> Result<IntakeConfig, SettingsError> {
    let empty = Map::new();
    let settings = settings.as_object().unwrap_or(&empty);
    let url = text(settings, "url", "is required: the site's url")?;
    let email = text(
        settings,
        "email",
        "is required: the account's email address",
    )?;
    let token = text(settings, "token", "is required: the account's API token")?;
    let site = Site::new(&url, email, token)
        .map_err(|problem| SettingsError::new("url", format!("the url {problem}")))?;
    Ok(IntakeConfig {
        site,
        projects: names(
            settings,
            "project",
            "is required: name each project by its key",
        )?,
        claim_from: names(
            settings,
            "claim_from",
            "is required: name the status or statuses new issues are claimed from",
        )?,
    })
}

/// The one string `key` holds. An empty one is as missing as none, and `missing` says so.
fn text(
    settings: &Map<String, Value>,
    key: &'static str,
    missing: &str,
) -> Result<String, SettingsError> {
    match settings.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        None | Some(Value::Null | Value::String(_)) => {
            Err(SettingsError::new(key, format!("`{key}` {missing}")))
        }
        Some(_) => Err(SettingsError::new(
            key,
            format!("`{key}` expects a single value"),
        )),
    }
}

/// The names the list `key` holds, never none of them and none of them empty.
fn names(
    settings: &Map<String, Value>,
    key: &'static str,
    missing: &str,
) -> Result<Vec<String>, SettingsError> {
    let items = match settings.get(key) {
        None | Some(Value::Null) => &[],
        Some(Value::Array(items)) => items.as_slice(),
        Some(item) => std::slice::from_ref(item),
    };
    let names: Option<Vec<String>> = items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .collect();
    names
        .filter(|names| !names.is_empty())
        .ok_or_else(|| SettingsError::new(key, format!("`{key}` {missing}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings() -> Value {
        json!({ "url": "https://acme.atlassian.net", "email": "ada@acme.example",
                "token": "SECRET-9c1e", "project": ["OPS", "WEB"],
                "claim_from": ["To Do", "Ready 監視"] })
    }

    /// Every setting is read as written, and `Debug` keeps the token out.
    #[test]
    fn a_block_reads_as_written() {
        let config = intake_config(&settings()).unwrap();
        assert_eq!(config.projects, ["OPS", "WEB"]);
        assert_eq!(config.claim_from, ["To Do", "Ready 監視"]);
        assert_eq!(config.site.url(), "https://acme.atlassian.net");
        assert_eq!(config.site.email(), "ada@acme.example");
        assert_eq!(config.site.token(), "SECRET-9c1e");
        assert!(!format!("{config:?}").contains("SECRET"));
    }

    /// A setting left out, empty or of another shape is refused by name, and no refusal
    /// repeats the token.
    #[test]
    fn a_setting_that_names_nothing_is_refused() {
        for (key, value, refusal) in [
            (
                "url",
                json!(null),
                "setting `url`: `url` is required: the site's url",
            ),
            (
                "email",
                json!(""),
                "setting `email`: `email` is required: the account's email address",
            ),
            (
                "token",
                json!(null),
                "setting `token`: `token` is required: the account's API token",
            ),
            (
                "token",
                json!(["SECRET"]),
                "setting `token`: `token` expects a single value",
            ),
            (
                "project",
                json!([]),
                "setting `project`: `project` is required: name each project by its key",
            ),
            (
                "project",
                json!(["OPS", ""]),
                "setting `project`: `project` is required: name each project by its key",
            ),
            (
                "claim_from",
                json!(null),
                "setting `claim_from`: `claim_from` is required: name the status or statuses \
                 new issues are claimed from",
            ),
        ] {
            let mut block = settings();
            block[key] = value;
            let refused = intake_config(&block).map_err(|e| e.to_string());
            assert_eq!(refused, Err(refusal.to_string()), "{key}");
        }
        assert!(intake_config(&json!(null)).is_err());
    }
}
