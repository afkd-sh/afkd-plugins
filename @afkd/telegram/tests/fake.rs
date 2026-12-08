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
