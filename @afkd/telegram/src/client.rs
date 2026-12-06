//! The real [`BotApi`]: Telegram's Bot API over HTTPS (core.telegram.org/bots/api,
//! "Making requests"), a method per request at `<base>/bot<token>/<method>`.
//!
//! Every call sends its parameters as a JSON body, or as a `multipart/form-data` one
//! ([`crate::multipart`]) when a file goes with them. Every answer is the Bot API's envelope,
//! `{"ok":true,"result":…}` or `{"ok":false,"error_code":…,"description":…}`, on a 200 or a
//! 4xx alike, and a refusal is read into [`ApiError::Refused`] with Telegram's description
//! as it is and a 429's `parameters.retry_after`. Nothing here retries: a call's caller
//! decides what a 429 is worth waiting for.

use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::botapi::{ApiError, Body, BotApi, TgFileInfo, TgUpdate};
use crate::http::{Http, Reply};
use crate::multipart::form;

/// The Bot API's root, which a service's `base_url` replaces.
pub(crate) const TELEGRAM_BASE: &str = "https://api.telegram.org";

/// The Bot API spoken as one bot.
pub(crate) struct TelegramClient {
    base: String,
    token: String,
    http: Http,
}

impl TelegramClient {
    /// A client against the API root `base`, as the bot of `token`.
    pub(crate) fn new(base: &str, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            http: Http::new(token),
        }
    }

    /// Call `method` with `body`, and read its result as a `T`.
    fn request<T: DeserializeOwned>(&self, method: &str, body: &Body) -> Result<T, ApiError> {
        let url = format!("{}/bot{}/{method}", self.base, self.token);
        let reply = match body {
            Body::Json(params) => {
                self.http
                    .post(&url, "application/json", params.to_string().as_bytes())?
            }
            Body::Form { fields, files } => {
                let (content_type, bytes) = form(fields, files);
                self.http.post(&url, &content_type, &bytes)?
            }
        };
        read_reply(&reply)
    }
}

/// The Bot API's envelope, either way it comes.
#[derive(Deserialize)]
struct Envelope {
    ok: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error_code: Option<u16>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parameters: Option<Parameters>,
}

/// A refusal's `ResponseParameters`.
#[derive(Deserialize)]
struct Parameters {
    #[serde(default)]
    retry_after: Option<u64>,
}

/// The result `reply` carries, or the refusal it is.
fn read_reply<T: DeserializeOwned>(reply: &Reply) -> Result<T, ApiError> {
    let envelope: Envelope = serde_json::from_slice(&reply.body).map_err(|_| {
        ApiError::Decode(format!("HTTP {} without the Bot API's JSON", reply.status))
    })?;
    if !envelope.ok {
        return Err(ApiError::Refused {
            code: envelope.error_code.unwrap_or(reply.status),
            description: envelope
                .description
                .unwrap_or_else(|| format!("HTTP {}", reply.status)),
            retry_after: envelope
                .parameters
                .and_then(|p| p.retry_after)
                .map(Duration::from_secs),
        });
    }
    serde_json::from_value(envelope.result).map_err(|e| ApiError::Decode(e.to_string()))
}

impl BotApi for TelegramClient {
    fn set_deadline(&self, deadline: Option<Instant>) {
        self.http.set_deadline(deadline);
    }

    fn get_updates(
        &self,
        offset: Option<i64>,
        limit: u32,
        allowed: &[String],
    ) -> Result<Vec<TgUpdate>, ApiError> {
        let mut params = json!({"limit": limit, "timeout": 0, "allowed_updates": allowed});
        if let Some(offset) = offset {
            params["offset"] = json!(offset);
        }
        self.request::<Vec<Value>>("getUpdates", &Body::Json(params))?
            .into_iter()
            .map(TgUpdate::from_raw)
            .collect()
    }

    fn call(&self, method: &str, body: &Body) -> Result<Value, ApiError> {
        self.request(method, body)
    }

    fn get_file(&self, file_id: &str) -> Result<TgFileInfo, ApiError> {
        self.request("getFile", &Body::Json(json!({"file_id": file_id})))
    }

    fn download(&self, file_path: &str, cap: u64) -> Result<Vec<u8>, ApiError> {
        let url = format!("{}/file/bot{}/{file_path}", self.base, self.token);
        let reply = self.http.get_bytes(&url, cap)?;
        if reply.status == 200 {
            return Ok(reply.body);
        }
        // A file that is not there is answered in the envelope; anything else is a status.
        Err(read_reply::<Value>(&reply)
            .err()
            .unwrap_or(ApiError::Refused {
                code: reply.status,
                description: format!("HTTP {}", reply.status),
                retry_after: None,
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            body: body.as_bytes().to_vec(),
        }
    }

    /// A refusal is read with Telegram's description as it is, and a 429's wait.
    #[test]
    fn a_refusal_reads_its_code_description_and_wait() {
        let e = read_reply::<Value>(&reply(
            429,
            r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 7",
                "parameters":{"retry_after":7}}"#,
        ))
        .unwrap_err();
        assert_eq!(
            e,
            ApiError::Refused {
                code: 429,
                description: "Too Many Requests: retry after 7".into(),
                retry_after: Some(Duration::from_secs(7)),
            }
        );
        assert_eq!(e.to_string(), "Telegram rate-limited the bot for 7s");

        let e = read_reply::<Value>(&reply(
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
        ))
        .unwrap_err();
        assert_eq!(
            e,
            ApiError::Refused {
                code: 400,
                description: "Bad Request: chat not found".into(),
                retry_after: None,
            }
        );
        assert_eq!(
            e.to_string(),
            "Telegram refused it (error_code 400): Bad Request: chat not found"
        );
    }

    /// The result is given as Telegram sent it, whatever it is: an object, a list or `true`.
    #[test]
    fn a_result_is_given_back_as_it_is() {
        assert_eq!(
            read_reply::<Value>(&reply(200, r#"{"ok":true,"result":true}"#)).unwrap(),
            json!(true)
        );
        assert_eq!(
            read_reply::<Value>(&reply(
                200,
                r#"{"ok":true,"result":[{"update_id":1},{"update_id":2}]}"#
            ))
            .unwrap(),
            json!([{"update_id": 1}, {"update_id": 2}])
        );
        assert_eq!(
            read_reply::<Value>(&reply(
                200,
                r#"{"ok":true,"result":{"id":7,"is_bot":true}}"#
            ))
            .unwrap(),
            json!({"id": 7, "is_bot": true})
        );
    }

    /// A body that is not the envelope — a proxy's HTML page — is undecodable, naming the
    /// status.
    #[test]
    fn a_reply_that_is_not_the_envelope_is_undecodable() {
        let e = read_reply::<Value>(&reply(502, "<html>Bad Gateway</html>")).unwrap_err();
        assert_eq!(
            e,
            ApiError::Decode("HTTP 502 without the Bot API's JSON".into())
        );
    }
}
