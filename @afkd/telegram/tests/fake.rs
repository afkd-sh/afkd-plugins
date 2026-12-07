//! The fake Telegram's own checks, posted to as a raw client would: `attach://` is held for
//! every method, not one at a time. A multipart part is accepted when a JSON field refers to
//! it as `attach://<name>`; a part nothing refers to, a reference with no part, and a path on
//! a disk in a media field are each answered a 400 and recorded as invalid.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{json, Value};

use common::fake::{FakeTelegram, GROUP, TOKEN};

/// One part of a multipart body: a field, or a file under a name.
enum Part<'a> {
    Field(&'a str, &'a str),
    File(&'a str, &'a [u8]),
}

const BOUNDARY: &str = "----afkd-fake-test-boundary";

/// A multipart body of `parts`, and its `Content-Type`.
fn multipart(parts: &[Part]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        match part {
            Part::Field(name, value) => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    .as_bytes(),
            ),
            Part::File(name, bytes) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{name}.png\"\r\n\
                         Content-Type: image/png\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(bytes);
                body.extend_from_slice(b"\r\n");
            }
        }
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

/// POST `body` to `method` over a raw socket: the status and the JSON body of the answer.
fn post(fake: &FakeTelegram, method: &str, content_type: &str, body: &[u8]) -> (u16, Value) {
    let host = fake.base_url().trim_start_matches("http://").to_string();
    let mut stream = TcpStream::connect(&host).expect("connect to the fake");
    write!(
        stream,
        "POST /bot{TOKEN}/{method} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    let reply = String::from_utf8(reply).unwrap();
    let (head, json) = reply.split_once("\r\n\r\n").expect("an HTTP reply");
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("a status");
    (status, serde_json::from_str(json).expect("a JSON body"))
}

/// A media group of two photos, each by `attach://`, as the form field it is sent as.
fn group(first: &str, second: &str) -> String {
    json!([
        {"type": "photo", "media": first},
        {"type": "photo", "media": second},
    ])
    .to_string()
}

/// A part a JSON field refers to is answered `ok`, whatever the method: the references are
/// read off the form field's JSON text, and nothing is recorded as invalid.
#[test]
fn a_part_that_is_referred_to_is_accepted() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let media = group("attach://file0", "attach://file1");
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("media", &media),
        Part::File("file0", b"first"),
        Part::File("file1", b"second"),
    ]);
    let (status, answer) = post(&fake, "sendMediaGroup", &content_type, &body);
    assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{answer}");
    assert_eq!(answer["result"].as_array().map(Vec::len), Some(2));
    assert_eq!(fake.invalid_requests(), Vec::<String>::new());
    // The part is held under the file id the answer gives.
    let id = answer["result"][1]["photo"]
        .as_array()
        .and_then(|sizes| sizes.last())
        .and_then(|size| size["file_id"].as_str())
        .unwrap();
    assert_eq!(fake.file(id), Some(b"second".to_vec()));
}

/// A part no parameter documents and nothing refers to is recorded as invalid.
#[test]
fn a_part_nothing_refers_to_is_invalid() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let media = group("attach://file0", "attach://file1");
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("media", &media),
        Part::File("file0", b"first"),
        Part::File("file1", b"second"),
        Part::File("file2", b"stray"),
    ]);
    let (status, answer) = post(&fake, "sendMediaGroup", &content_type, &body);
    assert_eq!((status, &answer["ok"]), (400, &json!(false)), "{answer}");
    let invalid = fake.invalid_requests();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(
        invalid[0].starts_with("sendMediaGroup: ") && invalid[0].contains("file2"),
        "{invalid:?}"
    );
}

/// A reference with no part is recorded as invalid.
#[test]
fn a_reference_with_no_part_is_invalid() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let media = group("attach://file0", "attach://file1");
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("media", &media),
        Part::File("file0", b"first"),
    ]);
    let (status, answer) = post(&fake, "sendMediaGroup", &content_type, &body);
    assert_eq!((status, &answer["ok"]), (400, &json!(false)), "{answer}");
    let invalid = fake.invalid_requests();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(invalid[0].contains("attach://file1"), "{invalid:?}");
}

/// A path on a disk in a media field of a structured parameter is recorded as invalid, in a
/// JSON body as in a form.
#[test]
fn a_path_in_a_media_field_is_invalid() {
    let fake = FakeTelegram::start();
    let body = json!({"chat_id": GROUP.to_string(),
                      "media": [{"type": "photo", "media": "/tmp/x.png"},
                                {"type": "photo", "media": "/tmp/y.png"}]});
    let (status, answer) = post(
        &fake,
        "sendMediaGroup",
        "application/json",
        body.to_string().as_bytes(),
    );
    assert_eq!((status, &answer["ok"]), (400, &json!(false)), "{answer}");
    let invalid = fake.invalid_requests();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(invalid[0].contains("/tmp/x.png"), "{invalid:?}");

    // A form's JSON text is read the same way.
    let chat = GROUP.to_string();
    let media = group("/tmp/x.png", "attach://file0");
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("media", &media),
        Part::File("file0", b"second"),
    ]);
    let (status, _) = post(&fake, "sendMediaGroup", &content_type, &body);
    assert_eq!(status, 400);
    assert_eq!(fake.invalid_requests().len(), 2);
}

/// The references are read for every method, not only a media group's: a poll's media and an
/// option's media are held to them too, and a part beside a method that takes none is stray.
#[test]
fn attach_is_held_for_every_method() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let options = json!([{"text": "a"},
                         {"text": "b", "media": {"type": "photo", "media": "attach://file1"}}])
    .to_string();
    let media = json!({"type": "photo", "media": "attach://file0"}).to_string();
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("question", "Ship it?"),
        Part::Field("options", &options),
        Part::Field("media", &media),
        Part::File("file0", b"question"),
        Part::File("file1", b"option"),
    ]);
    let (status, answer) = post(&fake, "sendPoll", &content_type, &body);
    assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{answer}");
    assert_eq!(fake.invalid_requests(), Vec::<String>::new());

    let (content_type, body) = multipart(&[Part::File("file0", b"stray")]);
    let (status, _) = post(&fake, "getMe", &content_type, &body);
    assert_eq!(status, 400);
    let invalid = fake.invalid_requests();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(invalid[0].starts_with("getMe: "), "{invalid:?}");
}

/// An edit names its message by `chat_id` with `message_id`, or by `inline_message_id`: one that
/// names neither is recorded as invalid, and an inline one is answered `true`.
#[test]
fn an_edit_names_its_message_one_way_or_the_other() {
    let fake = FakeTelegram::start();
    let json = "application/json";
    let (status, answer) = post(
        &fake,
        "editMessageReplyMarkup",
        json,
        json!({"chat_id": GROUP.to_string()}).to_string().as_bytes(),
    );
    assert_eq!((status, &answer["ok"]), (400, &json!(false)), "{answer}");
    let invalid = fake.invalid_requests();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(
        invalid[0].starts_with("editMessageReplyMarkup: "),
        "{invalid:?}"
    );

    let (status, answer) = post(
        &fake,
        "editMessageReplyMarkup",
        json,
        json!({"inline_message_id": "AgAAAFgqBwDu7PQ"})
            .to_string()
            .as_bytes(),
    );
    assert_eq!((status, answer), (200, json!({"ok": true, "result": true})));
    assert_eq!(fake.invalid_requests().len(), 1);
}

/// Pressing a button the held message's keyboard does not have is a mistake of the test.
#[test]
#[should_panic(expected = "has no button with the callback_data `nope`")]
fn pressing_a_button_the_keyboard_lacks_panics() {
    let fake = FakeTelegram::start();
    fake.deliver(common::fake::recorded(GROUP, 4711));
    fake.press(GROUP, 4711, 111_111_111, "nope");
}
