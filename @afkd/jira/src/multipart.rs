//! A `multipart/form-data` body (RFC 7578) holding one file, built by hand: the shape Jira
//! takes an attachment in. ureq's own forms, its `multipart` feature, do not follow semver
//! yet and pull in more crates. The boundary and the quoting are `@afkd/telegram`'s.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The `Content-Type` header and the body of a form holding the file `name` of `bytes` under
/// `field`. The boundary is drawn until it appears in no byte of the file.
pub(crate) fn form(field: &str, name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = boundary(|b| !contains(bytes, format!("--{b}").as_bytes()));
    let mut body = Vec::with_capacity(bytes.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n",
            quoted(field),
            quoted(name)
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// The first boundary `fits` takes, drawn from the clock and a counter.
fn boundary(fits: impl Fn(&str) -> bool) -> String {
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    loop {
        let n = DRAWS.fetch_add(1, Ordering::Relaxed);
        let b = format!(
            "afkd-jira-{:016x}{:016x}",
            seed ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            n
        );
        if fits(&b) {
            return b;
        }
    }
}

/// Whether `needle` appears in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// `s` fit for a quoted header parameter: a quote, CR and LF percent-encoded, as browsers
/// send a file name holding one (RFC 7578 §4.2).
fn quoted(s: &str) -> String {
    s.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form is one part holding the exact bytes, its name quoted and kept in UTF-8, and
    /// its boundary appears in none of them.
    #[test]
    fn a_form_holds_the_exact_bytes_under_a_quoted_name() {
        let mut bytes: Vec<u8> = (0..=255u8).collect();
        bytes.extend_from_slice(b"\r\n--afkd-jira-0000000000000000\r\n--\r\n");
        let (content_type, body) = form("file", "監視 \"prod\"\r\n.log", &bytes);
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        assert!(!contains(&bytes, boundary.as_bytes()));
        let mut expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"監視 %22prod%22%0D%0A.log\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        expected.extend_from_slice(&bytes);
        expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        assert_eq!(body, expected);
    }

    /// A draw that would collide is passed over.
    #[test]
    fn a_colliding_boundary_is_drawn_again() {
        let first = boundary(|_| true);
        let next = boundary(|b| b != first);
        assert_ne!(first, next);
    }
}
