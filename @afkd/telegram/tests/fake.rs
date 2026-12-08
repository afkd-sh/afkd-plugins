//! The fake Telegram's own checks, posted to as a raw client would: `attach://` is held for
//! every method, not one at a time. A multipart part is accepted when a JSON field refers to
//! it as `attach://<name>`; a part nothing refers to, a reference with no part, and a path on
//! a disk in a media field are each answered a 400 and recorded as invalid.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{json, Value};

use common::fake::{FakeTelegram, General, GROUP, PRIVATE, TOKEN};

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

/// POST the JSON `body` to `method`: the status and the JSON body of the answer.
fn call(fake: &FakeTelegram, method: &str, body: Value) -> (u16, Value) {
    post(
        fake,
        method,
        "application/json",
        body.to_string().as_bytes(),
    )
}

/// The description of a refusal, which must be a 400.
fn refusal(answer: (u16, Value)) -> String {
    let (status, body) = answer;
    assert_eq!((status, &body["ok"]), (400, &json!(false)), "{body}");
    body["description"].as_str().unwrap().to_string()
}

/// A message in the supergroup as a user sent it, in the topic `thread` if there is one.
fn said(id: i64, thread: Option<i64>) -> Value {
    let mut message = json!({
        "message_id": id,
        "from": {"id": 111_111_111, "is_bot": false, "first_name": "Anna"},
        "chat": {"id": GROUP, "title": "Drift 🚀", "type": "supergroup"},
        "date": 1_794_219_000 + id,
        "text": format!("message {id}"),
    });
    if let Some(thread) = thread {
        message["message_thread_id"] = json!(thread);
        message["is_topic_message"] = json!(true);
    }
    message
}

/// `body` with the fields of `extra` beside it.
fn with(mut body: Value, extra: Value) -> Value {
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body
}

/// A chat's photo is an upload and nothing else, and a private chat's photo and title are
/// Telegram's to refuse; the photo, the title, the description and the sticker set are held.
#[test]
fn a_chats_own_settings_are_held() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let (content_type, body) =
        multipart(&[Part::Field("chat_id", &chat), Part::File("photo", b"png")]);
    let (status, answer) = post(&fake, "setChatPhoto", &content_type, &body);
    assert_eq!((status, answer), (200, json!({"ok": true, "result": true})));
    let state = fake.chat_state(GROUP);
    assert_eq!(state.photo, Some(b"png".to_vec()));
    assert_eq!(state.title.as_deref(), Some("Drift 🚀"));
    let ids = state.photo_files.clone().unwrap();
    assert_eq!(fake.file(&ids[0]), Some(b"png".to_vec()));
    assert_eq!(fake.file(&ids[2]), Some(b"png".to_vec()));

    for (method, params) in [
        (
            "setChatTitle",
            json!({"chat_id": GROUP, "title": "Drift 🛰"}),
        ),
        (
            "setChatDescription",
            json!({"chat_id": GROUP, "description": "deploys"}),
        ),
        (
            "setChatStickerSet",
            json!({"chat_id": GROUP, "sticker_set_name": "HotCherry"}),
        ),
    ] {
        assert_eq!(call(&fake, method, params).0, 200, "{method}");
    }
    let (_, info) = call(&fake, "getChat", json!({"chat_id": GROUP}));
    let info = &info["result"];
    assert_eq!(info["title"], "Drift 🛰");
    assert_eq!(info["description"], "deploys");
    assert_eq!(info["sticker_set_name"], "HotCherry");
    assert_eq!(info["photo"]["big_file_id"], json!(ids[2]));
    assert_eq!(info["type"], "supergroup");
    let state = fake.chat_state(GROUP);
    assert_eq!(state.title.as_deref(), Some("Drift 🛰"));
    assert_eq!(state.description.as_deref(), Some("deploys"));
    assert_eq!(state.sticker_set.as_deref(), Some("HotCherry"));

    // A description left out clears it, and the photo and the sticker set go.
    call(&fake, "setChatDescription", json!({"chat_id": GROUP}));
    call(&fake, "deleteChatPhoto", json!({"chat_id": GROUP}));
    call(&fake, "deleteChatStickerSet", json!({"chat_id": GROUP}));
    let state = fake.chat_state(GROUP);
    assert_eq!(
        (
            state.description,
            state.photo,
            state.photo_files,
            state.sticker_set
        ),
        (None, None, None, None)
    );

    // A private chat takes neither a photo nor a title.
    let private = PRIVATE.to_string();
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &private),
        Part::File("photo", b"png"),
    ]);
    assert_eq!(
        refusal(post(&fake, "setChatPhoto", &content_type, &body)),
        "Bad Request: chat photo can't be changed in a private chat"
    );
    assert_eq!(
        refusal(call(
            &fake,
            "setChatTitle",
            json!({"chat_id": PRIVATE, "title": "x"})
        )),
        "Bad Request: chat title can't be changed in a private chat"
    );
    assert_eq!(fake.invalid_requests(), Vec::<String>::new());

    // What the plugin must never send is recorded: a photo that is no upload, a title that is
    // empty or over 128 characters.
    let photo = json!({"chat_id": GROUP, "photo": "AgACAgQ"});
    assert_eq!(call(&fake, "setChatPhoto", photo).0, 400);
    let empty = json!({"chat_id": GROUP, "title": ""});
    assert_eq!(call(&fake, "setChatTitle", empty).0, 400);
    let long = json!({"chat_id": GROUP, "title": "x".repeat(129)});
    assert_eq!(call(&fake, "setChatTitle", long).0, 400);
    assert_eq!(
        fake.invalid_requests().len(),
        3,
        "{:?}",
        fake.invalid_requests()
    );
}

/// A message is pinned in the topic it is in, else in the chat; an unpin names a message or takes
/// the latest by date; a clear empties one list; a message not held is not pinned.
#[test]
fn messages_are_pinned_in_a_chat_or_a_topic() {
    let fake = FakeTelegram::start();
    let (_, topic) = call(
        &fake,
        "createForumTopic",
        json!({"chat_id": GROUP, "name": "Releases"}),
    );
    let thread = topic["result"]["message_thread_id"].as_i64().unwrap();
    for (id, thread) in [(900, None), (901, None), (902, Some(thread))] {
        fake.deliver(said(id, thread));
    }
    for id in [900, 901, 902] {
        let pin = json!({"chat_id": GROUP, "message_id": id});
        let (status, answer) = call(&fake, "pinChatMessage", pin);
        assert_eq!(
            (status, answer),
            (200, json!({"ok": true, "result": true})),
            "{id}"
        );
    }
    assert_eq!(fake.pinned(GROUP), vec![900, 901]);
    assert_eq!(fake.topic(GROUP, thread).unwrap().pinned, vec![902]);
    let (_, info) = call(&fake, "getChat", json!({"chat_id": GROUP}));
    assert_eq!(info["result"]["pinned_message"]["message_id"], 901);

    // No message_id: the latest by date. A named one comes off wherever it is pinned.
    call(&fake, "unpinChatMessage", json!({"chat_id": GROUP}));
    assert_eq!(fake.pinned(GROUP), vec![900]);
    let off = json!({"chat_id": GROUP, "message_id": 902});
    call(&fake, "unpinChatMessage", off);
    assert_eq!(fake.topic(GROUP, thread).unwrap().pinned, Vec::<i64>::new());

    let on = json!({"chat_id": GROUP, "message_id": 902});
    call(&fake, "pinChatMessage", on);
    call(&fake, "unpinAllChatMessages", json!({"chat_id": GROUP}));
    assert_eq!(fake.pinned(GROUP), Vec::<i64>::new());
    assert_eq!(fake.topic(GROUP, thread).unwrap().pinned, vec![902]);
    let all = json!({"chat_id": GROUP, "message_thread_id": thread});
    call(&fake, "unpinAllForumTopicMessages", all);
    assert_eq!(fake.topic(GROUP, thread).unwrap().pinned, Vec::<i64>::new());
    let again = json!({"chat_id": GROUP, "message_id": 900});
    call(&fake, "pinChatMessage", again);
    let general = json!({"chat_id": GROUP});
    call(&fake, "unpinAllGeneralForumTopicMessages", general);
    assert_eq!(fake.pinned(GROUP), Vec::<i64>::new());

    let unheld = json!({"chat_id": GROUP, "message_id": 999});
    assert_eq!(
        refusal(call(&fake, "pinChatMessage", unheld)),
        "Bad Request: message to pin not found"
    );
    let unknown = json!({"chat_id": GROUP, "message_thread_id": 31});
    assert_eq!(
        refusal(call(&fake, "unpinAllForumTopicMessages", unknown)),
        "Bad Request: TOPIC_ID_INVALID"
    );
    // Only a message_id names what a business connection unpins.
    let business = json!({"chat_id": GROUP, "business_connection_id": "bc1"});
    assert_eq!(call(&fake, "unpinChatMessage", business).0, 400);
    assert_eq!(
        fake.invalid_requests().len(),
        1,
        "{:?}",
        fake.invalid_requests()
    );
}

/// A forum topic is made with a thread of its own and one of the six colors, edited, closed,
/// reopened and deleted with its messages; Telegram's refusals are held to.
#[test]
fn forum_topics_are_created_edited_closed_and_deleted() {
    let fake = FakeTelegram::start();
    let (_, made) = call(
        &fake,
        "createForumTopic",
        json!({"chat_id": GROUP, "name": "Releases", "icon_color": 16_766_590,
               "icon_custom_emoji_id": "5434144690511290129"}),
    );
    let topic = &made["result"];
    let thread = topic["message_thread_id"].as_i64().unwrap();
    assert_eq!(
        (
            &topic["name"],
            &topic["icon_color"],
            &topic["icon_custom_emoji_id"]
        ),
        (
            &json!("Releases"),
            &json!(16_766_590),
            &json!("5434144690511290129")
        )
    );
    // The topic is named by the message that announces it, whose id no other message takes.
    let announced = fake.message(GROUP, thread).unwrap();
    assert_eq!(announced["forum_topic_created"]["name"], "Releases");
    let (_, plain) = call(
        &fake,
        "createForumTopic",
        json!({"chat_id": GROUP, "name": "Plain"}),
    );
    assert_ne!(plain["result"]["message_thread_id"], json!(thread));
    assert_eq!(plain["result"]["icon_color"], 7_322_096);
    assert_eq!(plain["result"].get("icon_custom_emoji_id"), None);

    let on = |extra: Value| {
        with(
            json!({"chat_id": GROUP, "message_thread_id": thread}),
            extra,
        )
    };
    let edit = on(json!({"name": "Shipped", "icon_custom_emoji_id": ""}));
    call(&fake, "editForumTopic", edit);
    let held = fake.topic(GROUP, thread).unwrap();
    assert_eq!(
        (
            held.name.as_str(),
            held.icon_custom_emoji_id,
            held.icon_color
        ),
        ("Shipped", None, 16_766_590)
    );
    // A name left out keeps the name.
    let icon = on(json!({"icon_custom_emoji_id": "5312536423851630001"}));
    call(&fake, "editForumTopic", icon);
    let held = fake.topic(GROUP, thread).unwrap();
    assert_eq!(held.name, "Shipped");
    assert_eq!(
        held.icon_custom_emoji_id.as_deref(),
        Some("5312536423851630001")
    );

    // A message sent into the topic is in it, and the topic's deletion takes it away.
    let (_, sent) = call(
        &fake,
        "sendMessage",
        json!({"chat_id": GROUP, "text": "hi", "message_thread_id": thread}),
    );
    assert_eq!(sent["result"]["message_thread_id"], json!(thread));
    let sent_id = sent["result"]["message_id"].as_i64().unwrap();
    call(&fake, "closeForumTopic", on(json!({})));
    assert!(fake.topic(GROUP, thread).unwrap().closed);
    assert_eq!(
        refusal(call(&fake, "closeForumTopic", on(json!({})))),
        "Bad Request: TOPIC_NOT_MODIFIED"
    );
    assert_eq!(
        refusal(call(&fake, "editForumTopic", on(json!({"name": "Late"})))),
        "Bad Request: TOPIC_CLOSED"
    );
    call(&fake, "reopenForumTopic", on(json!({})));
    assert!(!fake.topic(GROUP, thread).unwrap().closed);
    assert_eq!(
        refusal(call(&fake, "reopenForumTopic", on(json!({})))),
        "Bad Request: TOPIC_NOT_MODIFIED"
    );
    assert_eq!(
        refusal(call(
            &fake,
            "editForumTopic",
            on(json!({"name": "Shipped"}))
        )),
        "Bad Request: TOPIC_NOT_MODIFIED"
    );

    call(&fake, "deleteForumTopic", on(json!({})));
    assert_eq!(fake.topic(GROUP, thread), None);
    assert_eq!(
        (fake.message(GROUP, thread), fake.message(GROUP, sent_id)),
        (None, None)
    );
    assert_eq!(
        refusal(call(&fake, "closeForumTopic", on(json!({})))),
        "Bad Request: TOPIC_ID_INVALID"
    );

    let color = json!({"chat_id": GROUP, "name": "x", "icon_color": 255});
    assert_eq!(
        refusal(call(&fake, "createForumTopic", color)),
        "Bad Request: invalid topic icon color"
    );
    let nameless = json!({"chat_id": GROUP, "name": ""});
    assert_eq!(call(&fake, "createForumTopic", nameless).0, 400);
    assert_eq!(
        fake.invalid_requests().len(),
        1,
        "{:?}",
        fake.invalid_requests()
    );
}

/// The General topic starts open and visible; hiding it closes it and reopening it unhides it.
#[test]
fn the_general_topic_is_closed_hidden_and_renamed() {
    let fake = FakeTelegram::start();
    let chat = json!({"chat_id": GROUP});
    let general = |name: &str, closed: bool, hidden: bool| General {
        name: name.into(),
        closed,
        hidden,
    };
    assert_eq!(fake.general_topic(GROUP), general("General", false, false));
    let rename = json!({"chat_id": GROUP, "name": "Main"});
    call(&fake, "editGeneralForumTopic", rename);
    call(&fake, "closeGeneralForumTopic", chat.clone());
    assert_eq!(fake.general_topic(GROUP), general("Main", true, false));
    let late = json!({"chat_id": GROUP, "name": "Back"});
    assert_eq!(
        refusal(call(&fake, "editGeneralForumTopic", late)),
        "Bad Request: TOPIC_CLOSED"
    );
    call(&fake, "hideGeneralForumTopic", chat.clone());
    assert_eq!(fake.general_topic(GROUP), general("Main", true, true));
    assert_eq!(
        refusal(call(&fake, "hideGeneralForumTopic", chat.clone())),
        "Bad Request: TOPIC_NOT_MODIFIED"
    );
    call(&fake, "reopenGeneralForumTopic", chat.clone());
    assert_eq!(fake.general_topic(GROUP), general("Main", false, false));
    call(&fake, "hideGeneralForumTopic", chat.clone());
    call(&fake, "unhideGeneralForumTopic", chat.clone());
    assert_eq!(fake.general_topic(GROUP), general("Main", true, false));
    assert_eq!(
        refusal(call(&fake, "unhideGeneralForumTopic", chat)),
        "Bad Request: TOPIC_NOT_MODIFIED"
    );
}

/// The members the bot changed are read back as `ChatMember`s of their status, and counted.
#[test]
fn members_are_read_as_chat_members() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let ask = |method: &str, extra: Value| {
        call(&fake, method, with(json!({"chat_id": GROUP}), extra)).1["result"].clone()
    };
    let before = ask("getChatMemberCount", json!({})).as_i64().unwrap();
    assert!(before >= 1);
    assert_eq!(
        ask("getChatMember", json!({"user_id": anna}))["status"],
        "member"
    );
    assert_eq!(ask("getChatAdministrators", json!({})), json!([]));

    ask(
        "promoteChatMember",
        json!({"user_id": anna, "can_pin_messages": true}),
    );
    ask(
        "setChatAdministratorCustomTitle",
        json!({"user_id": anna, "custom_title": "release captain"}),
    );
    let admin = ask("getChatMember", json!({"user_id": anna}));
    assert_eq!(
        (
            &admin["status"],
            &admin["can_pin_messages"],
            &admin["can_delete_messages"],
            &admin["custom_title"]
        ),
        (
            &json!("administrator"),
            &json!(true),
            &json!(false),
            &json!("release captain")
        )
    );
    assert_eq!(ask("getChatAdministrators", json!({})), json!([admin]));

    ask(
        "restrictChatMember",
        json!({"user_id": anna, "permissions": {"can_send_messages": false},
               "until_date": 1_794_300_000}),
    );
    let restricted = ask("getChatMember", json!({"user_id": anna}));
    assert_eq!(
        (
            &restricted["status"],
            &restricted["can_send_messages"],
            &restricted["until_date"]
        ),
        (&json!("restricted"), &json!(false), &json!(1_794_300_000))
    );
    assert_eq!(ask("getChatMemberCount", json!({})).as_i64(), Some(before));

    ask("banChatMember", json!({"user_id": anna}));
    assert_eq!(
        ask("getChatMember", json!({"user_id": anna}))["status"],
        "kicked"
    );
    assert_eq!(
        ask("getChatMemberCount", json!({})).as_i64(),
        Some(before - 1)
    );
    ask("unbanChatMember", json!({"user_id": anna}));
    assert_eq!(
        ask("getChatMember", json!({"user_id": anna}))["status"],
        "left"
    );
    assert_eq!(
        ask("getChatMemberCount", json!({})).as_i64(),
        Some(before - 1)
    );
    ask(
        "setChatMemberTag",
        json!({"user_id": 222_222_222, "tag": "dev"}),
    );
    assert_eq!(
        ask("getChatMember", json!({"user_id": 222_222_222}))["tag"],
        "dev"
    );

    let stranger = json!({"chat_id": GROUP, "user_id": 5});
    assert_eq!(
        refusal(call(&fake, "getChatMember", stranger)),
        "Bad Request: user not found"
    );
}

/// Leaving a chat takes it from the bot: every later call is `chat not found`.
#[test]
fn a_chat_that_is_left_is_not_found() {
    let fake = FakeTelegram::start();
    assert_eq!(call(&fake, "leaveChat", json!({"chat_id": GROUP})).0, 200);
    for method in [
        "getChat",
        "getChatMemberCount",
        "leaveChat",
        "deleteChatPhoto",
    ] {
        let gone = refusal(call(&fake, method, json!({"chat_id": GROUP})));
        assert_eq!(gone, "Bad Request: chat not found", "{method}");
    }
}

/// A user's boosts and personal chat are what a test seeded, the personal chat's last `limit`.
#[test]
fn boosts_and_a_personal_chat_are_read_back() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let boosts = json!({"chat_id": GROUP, "user_id": anna});
    let none = call(&fake, "getUserChatBoosts", boosts.clone());
    assert_eq!(none.1["result"], json!({"boosts": []}));
    fake.seed_boost(GROUP, anna, "boost-1", 1_794_300_000);
    let (_, held) = call(&fake, "getUserChatBoosts", boosts);
    let boost = &held["result"]["boosts"][0];
    assert_eq!(
        (&boost["boost_id"], &boost["expiration_date"]),
        (&json!("boost-1"), &json!(1_794_300_000))
    );
    assert_eq!(boost["source"]["user"]["id"], anna);

    fake.seed_personal_chat(anna, &["one", "two", "three"]);
    let (_, last) = call(
        &fake,
        "getUserPersonalChatMessages",
        json!({"user_id": anna, "limit": 2}),
    );
    let texts: Vec<&str> = last["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["two", "three"]);
    let over = json!({"user_id": anna, "limit": 21});
    assert_eq!(call(&fake, "getUserPersonalChatMessages", over).0, 400);
    assert_eq!(
        fake.invalid_requests().len(),
        1,
        "{:?}",
        fake.invalid_requests()
    );
    let stranger = json!({"user_id": 5, "limit": 1});
    assert_eq!(
        refusal(call(&fake, "getUserPersonalChatMessages", stranger)),
        "Bad Request: user not found"
    );
}

/// The commands are held per scope and language code: a call names exactly the list it set, an
/// empty list or a delete removes it, and nothing is held for a scope never set.
#[test]
fn commands_are_held_by_scope_and_language() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let command = |name: &str| json!({"command": name, "description": format!("do {name}")});
    let member = json!({"type": "chat_member", "chat_id": GROUP.to_string(), "user_id": anna});
    let default = json!({"type": "default"});
    let get = |scope: Option<Value>, language: &str| {
        let mut body = json!({"language_code": language});
        if let Some(scope) = scope {
            body["scope"] = scope;
        }
        call(&fake, "getMyCommands", body).1["result"].clone()
    };

    assert_eq!(get(None, ""), json!([]));
    let set = json!({"commands": [command("start"), command("help")]});
    assert_eq!(call(&fake, "setMyCommands", set).1["result"], true);
    let set = json!({"commands": [command("status")], "scope": member, "language_code": "sv"});
    call(&fake, "setMyCommands", set);
    let ephemeral = json!({"commands": [{"command": "tmp", "description": "x",
                                         "is_ephemeral": true}],
                           "scope": {"type": "all_private_chats"}});
    call(&fake, "setMyCommands", ephemeral);

    assert_eq!(get(None, ""), json!([command("start"), command("help")]));
    assert_eq!(
        get(Some(default.clone()), ""),
        json!([command("start"), command("help")])
    );
    assert_eq!(get(Some(member.clone()), "sv"), json!([command("status")]));
    assert_eq!(get(Some(member.clone()), ""), json!([]), "another language");
    assert_eq!(get(None, "sv"), json!([]), "another scope");
    assert_eq!(
        get(Some(json!({"type": "all_private_chats"})), "")[0]["is_ephemeral"],
        true
    );
    assert_eq!(
        fake.my_commands(member.clone(), "sv"),
        vec![command("status")]
    );
    assert_eq!(fake.my_commands(default.clone(), "").len(), 2);

    call(
        &fake,
        "deleteMyCommands",
        json!({"scope": member, "language_code": "sv"}),
    );
    assert_eq!(get(Some(member), "sv"), json!([]));
    assert_eq!(get(None, "").as_array().unwrap().len(), 2, "the rest stays");
    call(&fake, "setMyCommands", json!({"commands": []}));
    assert_eq!(fake.my_commands(default, ""), Vec::<Value>::new());
}

/// The name, the description and the short description are held per language: the dedicated one
/// is read first, then the one for every language, and an empty text removes a dedicated one.
#[test]
fn the_name_and_the_descriptions_are_held_per_language() {
    let fake = FakeTelegram::start();
    let get = |method: &str, language: &str| {
        call(&fake, method, json!({"language_code": language})).1["result"].clone()
    };
    assert_eq!(get("getMyName", "sv"), json!({"name": "afkd"}));
    assert_eq!(get("getMyDescription", ""), json!({"description": ""}));

    call(&fake, "setMyName", json!({"name": "Drift"}));
    call(
        &fake,
        "setMyName",
        json!({"name": "Drift på svenska", "language_code": "sv"}),
    );
    call(
        &fake,
        "setMyDescription",
        json!({"description": "A bot that deploys", "language_code": "en"}),
    );
    call(
        &fake,
        "setMyShortDescription",
        json!({"short_description": "Deploys"}),
    );
    assert_eq!(get("getMyName", "sv"), json!({"name": "Drift på svenska"}));
    assert_eq!(get("getMyName", "de"), json!({"name": "Drift"}));
    assert_eq!(
        get("getMyDescription", "en"),
        json!({"description": "A bot that deploys"})
    );
    assert_eq!(
        get("getMyDescription", "sv"),
        json!({"description": ""}),
        "none for every language"
    );
    assert_eq!(
        get("getMyShortDescription", "fr"),
        json!({"short_description": "Deploys"})
    );
    assert_eq!(fake.my_name("sv").as_deref(), Some("Drift på svenska"));
    assert_eq!(
        fake.my_description("en").as_deref(),
        Some("A bot that deploys")
    );
    assert_eq!(fake.my_short_description("").as_deref(), Some("Deploys"));

    call(
        &fake,
        "setMyName",
        json!({"name": "", "language_code": "sv"}),
    );
    assert_eq!(fake.my_name("sv"), None);
    assert_eq!(get("getMyName", "sv"), json!({"name": "Drift"}));
}

/// `setMySettings` keeps what it is sent, and `getMe` answers the `BotFullInfo` it changed.
#[test]
fn the_settings_are_reflected_by_get_me() {
    let fake = FakeTelegram::start();
    let me = |fake: &FakeTelegram| call(fake, "getMe", json!({})).1["result"].clone();
    assert_eq!(me(&fake)["supports_inline_queries"], false);
    assert_eq!(me(&fake)["inline_query_placeholder"], Value::Null);

    let set = json!({"supports_inline_queries": true, "inline_query_placeholder": "deploy…",
                     "can_join_groups": false, "inline_feedback_share_denominator": 10,
                     "can_communicate_with_bots": true, "callback_query_mode": "inline"});
    assert_eq!(call(&fake, "setMySettings", set.clone()).1["result"], true);
    let info = me(&fake);
    assert_eq!(
        (
            &info["supports_inline_queries"],
            &info["inline_query_placeholder"],
            &info["can_join_groups"],
            &info["can_read_all_group_messages"]
        ),
        (
            &json!(true),
            &json!("deploy…"),
            &json!(false),
            &json!(false)
        )
    );
    assert_eq!(Value::Object(fake.bot_settings()), set);

    // A setting not sent stays, and an empty placeholder is the default one.
    call(
        &fake,
        "setMySettings",
        json!({"inline_query_placeholder": ""}),
    );
    assert_eq!(me(&fake)["inline_query_placeholder"], Value::Null);
    assert_eq!(me(&fake)["supports_inline_queries"], true);
    assert_eq!(fake.bot_settings()["inline_feedback_share_denominator"], 10);
}

/// A profile photo is an upload or a file id the fake holds, static or animated; a new one
/// replaces the old and removing it leaves none.
#[test]
fn the_profile_photo_is_an_upload_or_a_file_id() {
    let fake = FakeTelegram::start();
    assert_eq!(fake.profile_photo(), None);
    let (content_type, body) = multipart(&[
        Part::Field("photo", r#"{"type":"static","photo":"attach://file0"}"#),
        Part::File("file0", b"PNGBYTES"),
    ]);
    let (status, set) = post(&fake, "setMyProfilePhoto", &content_type, &body);
    assert_eq!((status, &set["result"]), (200, &json!(true)));
    let held = fake.profile_photo().unwrap();
    assert_eq!(
        (
            held.animated,
            held.bytes.as_slice(),
            held.main_frame_timestamp
        ),
        (false, &b"PNGBYTES"[..], None)
    );

    fake.seed_file("CgACAgQAAxkDAAIanim", b"MP4BYTES");
    let animated = json!({"photo": {"type": "animated", "animation": "CgACAgQAAxkDAAIanim",
                                    "main_frame_timestamp": 1.5}});
    assert_eq!(call(&fake, "setMyProfilePhoto", animated).0, 200);
    let held = fake.profile_photo().unwrap();
    assert_eq!(
        (held.animated, held.file_id.as_str(), held.bytes.as_slice()),
        (true, "CgACAgQAAxkDAAIanim", &b"MP4BYTES"[..])
    );
    assert_eq!(held.main_frame_timestamp, Some(1.5));

    let unknown = json!({"photo": {"type": "static", "photo": "AgACunknown"}});
    assert_eq!(
        refusal(call(&fake, "setMyProfilePhoto", unknown)),
        "Bad Request: invalid file_id"
    );
    assert_eq!(
        call(&fake, "removeMyProfilePhoto", json!({})).1["result"],
        true
    );
    assert_eq!(fake.profile_photo(), None);
}

/// A menu button is held per private chat and by default; a chat with none shows the default.
#[test]
fn the_menu_button_is_held_per_chat_and_by_default() {
    let fake = FakeTelegram::start();
    let get = |chat: Option<i64>| {
        let body = chat.map_or(json!({}), |chat| json!({"chat_id": chat}));
        call(&fake, "getChatMenuButton", body).1["result"].clone()
    };
    assert_eq!(get(None), json!({"type": "default"}));
    let app = json!({"type": "web_app", "text": "Open",
                     "web_app": {"url": "https://example.com/app"}});
    call(&fake, "setChatMenuButton", json!({"menu_button": app}));
    assert_eq!(get(None), app);
    assert_eq!(
        get(Some(PRIVATE)),
        app,
        "a chat with none shows the default"
    );
    call(
        &fake,
        "setChatMenuButton",
        json!({"chat_id": PRIVATE, "menu_button": {"type": "commands"}}),
    );
    assert_eq!(get(Some(PRIVATE)), json!({"type": "commands"}));
    assert_eq!(fake.menu_button(Some(PRIVATE)), json!({"type": "commands"}));
    assert_eq!(fake.menu_button(None), app);
    // None sent is the default button, which a chat shows when it has none of its own.
    call(&fake, "setChatMenuButton", json!({"chat_id": PRIVATE}));
    assert_eq!(get(Some(PRIVATE)), app);
}

/// The default administrator rights are held apart for groups and channels, and none sent
/// clears them.
#[test]
fn the_default_administrator_rights_are_held_for_groups_and_channels() {
    let fake = FakeTelegram::start();
    let get = |channels: bool| {
        call(
            &fake,
            "getMyDefaultAdministratorRights",
            json!({"for_channels": channels}),
        )
        .1["result"]
            .clone()
    };
    assert_eq!(get(false)["can_delete_messages"], false);
    assert_eq!(fake.default_administrator_rights(false), None);
    call(
        &fake,
        "setMyDefaultAdministratorRights",
        json!({"rights": {"can_delete_messages": true, "can_post_messages": true}}),
    );
    call(
        &fake,
        "setMyDefaultAdministratorRights",
        json!({"rights": {"can_invite_users": true}, "for_channels": true}),
    );
    let groups = get(false);
    assert_eq!(
        (
            &groups["can_delete_messages"],
            &groups["can_invite_users"],
            &groups["can_post_messages"]
        ),
        (&json!(true), &json!(false), &json!(true))
    );
    let channels = get(true);
    assert_eq!(
        (
            &channels["can_delete_messages"],
            &channels["can_invite_users"]
        ),
        (&json!(false), &json!(true))
    );
    assert_eq!(fake.default_administrator_rights(true), Some(channels));
    call(&fake, "setMyDefaultAdministratorRights", json!({}));
    assert_eq!(fake.default_administrator_rights(false), None);
    assert!(fake.default_administrator_rights(true).is_some());
}

/// A managed bot's token is read, and a replaced one is another and the only one that is read;
/// its access settings are changed and read back with the users added.
#[test]
fn a_managed_bots_token_is_replaced_and_its_access_is_set() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let managed = 8_800_000_001;
    fake.seed_managed_bot(managed, "8800000001:AAHold", false, &[]);
    let ask = |method: &str, extra: Value| {
        call(&fake, method, with(json!({"user_id": managed}), extra)).1["result"].clone()
    };
    assert_eq!(ask("getManagedBotToken", json!({})), "8800000001:AAHold");
    let fresh = ask("replaceManagedBotToken", json!({}));
    assert_ne!(fresh, "8800000001:AAHold");
    assert!(fresh.as_str().unwrap().starts_with("8800000001:"));
    assert_eq!(ask("getManagedBotToken", json!({})), fresh);
    assert_ne!(ask("replaceManagedBotToken", json!({})), fresh);
    assert!(!fake.managed_bot(managed).unwrap().is_access_restricted);

    assert_eq!(
        ask("getManagedBotAccessSettings", json!({})),
        json!({"is_access_restricted": false})
    );
    ask(
        "setManagedBotAccessSettings",
        json!({"is_access_restricted": true, "added_user_ids": [anna]}),
    );
    let access = ask("getManagedBotAccessSettings", json!({}));
    assert_eq!(access["is_access_restricted"], true);
    assert_eq!(access["added_users"][0]["id"], anna);
    assert_eq!(fake.managed_bot(managed).unwrap().added_users.len(), 1);
    ask(
        "setManagedBotAccessSettings",
        json!({"is_access_restricted": false}),
    );
    let open = ask("getManagedBotAccessSettings", json!({}));
    assert_eq!(open["is_access_restricted"], false);
}

/// A user and a chat are verified with their custom descriptions, and the verification is taken
/// off again.
#[test]
fn verification_is_given_and_removed() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let entities = json!([{"type": "text_link", "offset": 0, "length": 4,
                           "url": "https://example.com"}]);
    call(
        &fake,
        "verifyUser",
        json!({"user_id": anna, "custom_description": "Staff",
               "custom_description_entities": entities}),
    );
    call(&fake, "verifyChat", json!({"chat_id": GROUP.to_string()}));
    let held = fake.verified();
    let user = &held.users[&anna];
    assert_eq!(
        (user.custom_description.as_deref(), user.entities.as_ref()),
        (Some("Staff"), Some(&entities))
    );
    assert_eq!(held.chats[&GROUP].custom_description, None);

    let user = json!({"user_id": anna});
    assert_eq!(call(&fake, "removeUserVerification", user).0, 200);
    let chat = json!({"chat_id": GROUP});
    assert_eq!(call(&fake, "removeChatVerification", chat).0, 200);
    assert_eq!(fake.verified(), Default::default());
}

/// Telegram's refusals of the bot's own settings, each as `errors.json` records it.
#[test]
fn the_bots_own_settings_are_refused_as_telegram_refuses_them() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let ask = |method: &str, body: Value| refusal(call(&fake, method, body));

    for method in [
        "getManagedBotToken",
        "replaceManagedBotToken",
        "getManagedBotAccessSettings",
    ] {
        assert_eq!(
            ask(method, json!({"user_id": anna})),
            "Bad Request: managed bot not found",
            "{method}"
        );
    }
    let set = json!({"user_id": anna, "is_access_restricted": true});
    assert_eq!(
        ask("setManagedBotAccessSettings", set),
        "Bad Request: managed bot not found"
    );

    assert_eq!(
        ask("setMyName", json!({"name": "n".repeat(65)})),
        "Bad Request: bot name is too long"
    );
    assert_eq!(
        ask("setMyDescription", json!({"description": "d".repeat(513)})),
        "Bad Request: bot description is too long"
    );
    assert_eq!(
        ask(
            "setMyShortDescription",
            json!({"short_description": "s".repeat(121)})
        ),
        "Bad Request: bot short description is too long"
    );
    for (method, field, most) in [
        ("setMyName", "name", 64),
        ("setMyDescription", "description", 512),
        ("setMyShortDescription", "short_description", 120),
    ] {
        let at_most = json!({ field: "ö".repeat(most) });
        assert_eq!(call(&fake, method, at_most).0, 200, "{method}");
    }

    let many: Vec<Value> = (0..101)
        .map(|n| json!({"command": format!("c{n}"), "description": "x"}))
        .collect();
    assert_eq!(
        ask("setMyCommands", json!({"commands": many})),
        "Bad Request: BOT_COMMANDS_TOO_MUCH"
    );
    assert_eq!(
        fake.my_commands(json!({"type": "default"}), ""),
        Vec::<Value>::new()
    );
    let hundred: Vec<Value> = many.into_iter().take(100).collect();
    let set = json!({"commands": hundred});
    assert_eq!(call(&fake, "setMyCommands", set).0, 200);

    for denominator in [2, 11, 5000, -1] {
        let set = json!({"inline_feedback_share_denominator": denominator});
        assert_eq!(
            ask("setMySettings", set),
            "Bad Request: inline_feedback_share_denominator must be one of 0, 1, 10, 100 or 1000"
        );
    }
    for denominator in [0, 1, 10, 100, 1000] {
        let set = json!({"inline_feedback_share_denominator": denominator});
        assert_eq!(call(&fake, "setMySettings", set).0, 200);
    }

    let managed = 8_800_000_002;
    fake.seed_managed_bot(managed, "8800000002:AAHx", false, &[]);
    let eleven: Vec<i64> = (0..11).map(|n| anna + n).collect();
    let set = json!({"user_id": managed, "is_access_restricted": true,
                     "added_user_ids": eleven});
    assert_eq!(
        ask("setManagedBotAccessSettings", set),
        "Bad Request: too many added_user_ids"
    );

    // A group is no private chat, and nor is a chat the bot does not know.
    for chat in [GROUP, 5] {
        let set = json!({"chat_id": chat, "menu_button": {"type": "commands"}});
        assert_eq!(
            ask("setChatMenuButton", set),
            "Bad Request: chat not found",
            "{chat}"
        );
        assert_eq!(
            ask("getChatMenuButton", json!({"chat_id": chat})),
            "Bad Request: chat not found",
            "{chat}"
        );
    }
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );

    // A path on a disk is no file Telegram can take, wherever it is in the photo.
    let path = json!({"photo": {"type": "static", "photo": "/tmp/me.png"}});
    assert_eq!(call(&fake, "setMyProfilePhoto", path).0, 400);
    assert_eq!(
        fake.invalid_requests(),
        ["setMyProfilePhoto: a path on a disk is no file: /tmp/me.png"]
    );
    assert_eq!(fake.profile_photo(), None);
}

/// A sticker set is made from an `attach://` part and a file id, changed by each edit, read back
/// as a `StickerSet`, and gone with its last sticker or its deletion.
#[test]
fn a_sticker_set_is_made_edited_read_and_deleted() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let set = "drift_by_afkd_drift_bot";
    fake.seed_file("STK_A", b"A");
    let stickers = json!([
        {"sticker": "attach://file0", "format": "static", "emoji_list": ["🚀"]},
        {"sticker": "STK_A", "format": "video", "emoji_list": ["🐱"], "keywords": ["katt"]},
    ])
    .to_string();
    let (content_type, body) = multipart(&[
        Part::Field("user_id", &anna.to_string()),
        Part::Field("name", set),
        Part::Field("title", "Drift"),
        Part::Field("stickers", &stickers),
        Part::File("file0", b"rocket"),
    ]);
    let (status, answer) = post(&fake, "createNewStickerSet", &content_type, &body);
    assert_eq!((status, &answer["result"]), (200, &json!(true)), "{answer}");
    let held = fake.sticker_set(set).unwrap();
    assert_eq!(
        (held.owner, held.title.as_str(), held.sticker_type.as_str()),
        (anna, "Drift", "regular")
    );
    assert!(!held.needs_repainting);
    assert_eq!(
        fake.file(&held.stickers[0].file_id),
        Some(b"rocket".to_vec())
    );
    assert_eq!(held.stickers[1].file_id, "STK_A");
    assert_eq!(held.stickers[1].keywords, ["katt"]);

    let (status, answer) = call(&fake, "getStickerSet", json!({"name": set}));
    assert_eq!(status, 200, "{answer}");
    let result = &answer["result"];
    assert_eq!(
        (result["name"].clone(), result["sticker_type"].clone()),
        (json!(set), json!("regular"))
    );
    assert_eq!(result["stickers"].as_array().map(Vec::len), Some(2));
    assert_eq!(result["stickers"][1]["is_video"], true);
    assert_eq!(result["stickers"][1]["emoji"], "🐱");
    assert_eq!(result["stickers"][1]["set_name"], set);
    assert!(result.get("thumbnail").is_none());

    // The edits change what is held.
    let first = held.stickers[0].file_id.clone();
    for (method, body) in [
        (
            "setStickerPositionInSet",
            json!({"sticker": "STK_A", "position": 0}),
        ),
        (
            "setStickerEmojiList",
            json!({"sticker": "STK_A", "emoji_list": ["🙈", "🙉"]}),
        ),
        ("setStickerKeywords", json!({"sticker": "STK_A"})),
        (
            "setStickerSetTitle",
            json!({"name": set, "title": "Drifted"}),
        ),
        (
            "setStickerSetThumbnail",
            json!({"name": set, "user_id": anna, "thumbnail": "STK_A", "format": "video"}),
        ),
    ] {
        assert_eq!(call(&fake, method, body).0, 200, "{method}");
    }
    let held = fake.sticker_set(set).unwrap();
    assert_eq!(held.title, "Drifted");
    assert_eq!(held.thumbnail.as_deref(), Some("STK_A"));
    assert_eq!(held.stickers[0].file_id, "STK_A");
    assert_eq!(held.stickers[0].emoji_list, ["🙈", "🙉"]);
    assert_eq!(held.stickers[0].keywords, Vec::<String>::new());
    let (_, answer) = call(&fake, "getStickerSet", json!({"name": set}));
    assert_eq!(answer["result"]["thumbnail"]["file_id"], "STK_A");

    // The last sticker out takes the set with it, and so does a deletion.
    assert_eq!(
        call(&fake, "deleteStickerFromSet", json!({"sticker": "STK_A"})).0,
        200
    );
    assert_eq!(fake.sticker_set(set).unwrap().stickers.len(), 1);
    assert_eq!(
        call(&fake, "deleteStickerFromSet", json!({"sticker": first})).0,
        200
    );
    assert_eq!(fake.sticker_set(set), None);

    let stickers = json!([{"sticker": "STK_A", "format": "static", "emoji_list": ["🚀"]}]);
    let make = json!({"user_id": anna, "name": set, "title": "Again", "stickers": stickers});
    assert_eq!(call(&fake, "createNewStickerSet", make).0, 200);
    assert_eq!(call(&fake, "deleteStickerSet", json!({"name": set})).0, 200);
    assert_eq!(fake.sticker_set(set), None);
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );
}

/// Telegram's refusals of sticker sets, and the requests it takes no part of, which the fake
/// records as invalid.
#[test]
fn a_sticker_set_is_refused_as_telegram_refuses_it() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let set = "drift_by_afkd_drift_bot";
    fake.seed_file("STK_A", b"A");
    let one = json!([{"sticker": "STK_A", "format": "static", "emoji_list": ["🚀"]}]);
    let ask = |method: &str, body: Value| refusal(call(&fake, method, body));
    let make = |name: &str| json!({"user_id": anna, "name": name, "title": "Drift", "stickers": one.clone()});

    assert_eq!(call(&fake, "createNewStickerSet", make(set)).0, 200);
    assert_eq!(
        ask("createNewStickerSet", make(set)),
        "Bad Request: sticker set name is already occupied"
    );
    assert_eq!(
        ask("createNewStickerSet", make("drift_by_other_bot")),
        "Bad Request: sticker set name must end in \"_by_<bot username>\""
    );
    assert_eq!(
        ask(
            "createNewStickerSet",
            json!({"user_id": 5, "name": "x_by_afkd_drift_bot",
                                          "title": "t", "stickers": one})
        ),
        "Bad Request: user not found"
    );
    for (method, body) in [
        ("getStickerSet", json!({"name": "none_by_afkd_drift_bot"})),
        (
            "deleteStickerSet",
            json!({"name": "none_by_afkd_drift_bot"}),
        ),
        (
            "setStickerSetTitle",
            json!({"name": "none_by_afkd_drift_bot", "title": "t"}),
        ),
    ] {
        assert_eq!(
            ask(method, body),
            "Bad Request: STICKERSET_INVALID",
            "{method}"
        );
    }
    for (method, body) in [
        (
            "setStickerPositionInSet",
            json!({"sticker": "STK_Z", "position": 0}),
        ),
        ("deleteStickerFromSet", json!({"sticker": "STK_Z"})),
        (
            "setStickerEmojiList",
            json!({"sticker": "STK_Z", "emoji_list": ["🚀"]}),
        ),
        ("setStickerKeywords", json!({"sticker": "STK_Z"})),
        ("setStickerMaskPosition", json!({"sticker": "STK_Z"})),
    ] {
        assert_eq!(
            ask(method, body),
            "Bad Request: STICKER_INVALID",
            "{method}"
        );
    }
    assert_eq!(
        ask("sendSticker", json!({"chat_id": GROUP, "sticker": "STK_Z"})),
        "Bad Request: invalid file_id"
    );
    assert!(fake.invalid_requests().is_empty());

    // Invalid, whatever Telegram would answer.
    for (method, body, why) in [
        (
            "createNewStickerSet",
            json!({"user_id": anna, "name": "y_by_afkd_drift_bot", "title": "t",
                   "stickers": [{"sticker": "STK_A", "format": "gif", "emoji_list": ["🚀"]}]}),
            "sticker.format is not static, animated or video",
        ),
        (
            "createNewStickerSet",
            json!({"user_id": anna, "name": "y_by_afkd_drift_bot", "title": "t",
                   "stickers": [{"sticker": "STK_A", "format": "static", "emoji_list": []}]}),
            "emoji_list is not a list of 1-20 emoji",
        ),
        (
            "createNewStickerSet",
            json!({"user_id": anna, "name": "y_by_afkd_drift_bot", "title": "t", "stickers": []}),
            "stickers is not a list of 1-50 InputStickers",
        ),
        (
            "setStickerPositionInSet",
            json!({"sticker": "STK_A", "position": 3}),
            "position is not a place in the set",
        ),
        (
            "setStickerMaskPosition",
            json!({"sticker": "STK_A", "mask_position": {"point": "ears"}}),
            "mask_position is not a MaskPosition",
        ),
    ] {
        let said = refusal(call(&fake, method, body));
        assert_eq!(said, format!("Bad Request: {why}"), "{method}");
    }
    assert_eq!(fake.invalid_requests().len(), 5);
    assert_eq!(fake.sticker_set("y_by_afkd_drift_bot"), None);
}

/// An inline query the fake delivers, and a web app query a test seeds, are each answered
/// once; more than 50 results are refused and leave the query unanswered.
#[test]
fn inline_and_web_app_queries_are_answered_once() {
    let fake = FakeTelegram::start();
    let query = json!({"id": "iq-1", "from": {"id": 111_111_111, "is_bot": false,
                                              "first_name": "Anna"},
                       "query": "deploy", "offset": ""});
    fake.deliver_update("inline_query", query);
    fake.seed_web_app_query("wq-1", 111_111_111);
    let article = json!({"type": "article", "id": "a", "title": "A",
                         "input_message_content": {"message_text": "a"}});

    let many: Vec<Value> = (0..51).map(|_| article.clone()).collect();
    let answer = json!({"inline_query_id": "iq-1", "results": many});
    assert_eq!(
        refusal(call(&fake, "answerInlineQuery", answer)),
        "Bad Request: RESULTS_TOO_MUCH"
    );
    assert_eq!(fake.inline_answer("iq-1"), None);

    let answer = json!({"inline_query_id": "iq-1", "results": [article.clone()], "cache_time": 5});
    assert_eq!(call(&fake, "answerInlineQuery", answer.clone()).0, 200);
    assert_eq!(fake.inline_answer("iq-1"), Some(answer.clone()));
    let too_old =
        "Bad Request: query is too old and response timeout expired or query ID is invalid";
    assert_eq!(refusal(call(&fake, "answerInlineQuery", answer)), too_old);
    let unknown = json!({"inline_query_id": "iq-2", "results": []});
    assert_eq!(refusal(call(&fake, "answerInlineQuery", unknown)), too_old);

    let answer = json!({"web_app_query_id": "wq-1", "result": article});
    let (status, sent) = call(&fake, "answerWebAppQuery", answer.clone());
    assert_eq!(status, 200, "{sent}");
    assert!(sent["result"]["inline_message_id"].as_str().is_some());
    assert_eq!(fake.web_app_answer("wq-1"), Some(answer.clone()));
    assert_eq!(refusal(call(&fake, "answerWebAppQuery", answer)), too_old);
    assert!(fake.invalid_requests().is_empty());
}

/// A prepared inline message and a prepared keyboard button are minted an id and held with what
/// they were given; a button that asks for nothing is refused.
#[test]
fn prepared_messages_and_buttons_are_held() {
    let fake = FakeTelegram::start();
    let anna = 111_111_111;
    let article = json!({"type": "article", "id": "a", "title": "A",
                         "input_message_content": {"message_text": "a"}});
    let message = json!({"user_id": anna, "result": article, "allow_group_chats": true});
    let (status, saved) = call(&fake, "savePreparedInlineMessage", message.clone());
    assert_eq!(status, 200, "{saved}");
    let id = saved["result"]["id"].as_str().unwrap();
    assert!(saved["result"]["expiration_date"].as_i64().unwrap() > 0);
    assert_eq!(fake.prepared_message(id), Some(message));
    assert_eq!(fake.prepared_message("nothing"), None);

    let button = json!({"user_id": anna,
                        "button": {"text": "Pick", "request_users": {"request_id": 1}}});
    let (status, saved) = call(&fake, "savePreparedKeyboardButton", button.clone());
    assert_eq!(status, 200, "{saved}");
    let id = saved["result"]["id"].as_str().unwrap();
    assert_eq!(fake.prepared_button(id), Some(button));
    let plain = json!({"user_id": anna, "button": {"text": "Plain"}});
    assert_eq!(
        refusal(call(&fake, "savePreparedKeyboardButton", plain)),
        "Bad Request: BUTTON_TYPE_INVALID"
    );
    let stranger = json!({"user_id": 5, "result": article});
    assert_eq!(
        refusal(call(&fake, "savePreparedInlineMessage", stranger)),
        "Bad Request: user not found"
    );
    assert!(fake.invalid_requests().is_empty());
}
