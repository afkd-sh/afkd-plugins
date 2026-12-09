//! The fake Telegram's own checks, posted to as a raw client would: `attach://` is held for
//! every method, not one at a time. A multipart part is accepted when a JSON field refers to
//! it as `attach://<name>`; a part nothing refers to, a reference with no part, and a path on
//! a disk in a media field are each answered a 400 and recorded as invalid.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{json, Value};

use common::fake::{
    png, recorded_gifts, FakeTelegram, GameMessage, General, BOT_ID, BUSINESS_RIGHTS, GROUP,
    PRIVATE, TOKEN,
};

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

/// Anna, as a query carries her.
fn anna() -> Value {
    json!({"id": PRIVATE, "is_bot": false, "first_name": "Anna"})
}

const TOO_OLD: &str =
    "Bad Request: query is too old and response timeout expired or query ID is invalid";

/// An invoice is a message of the chat holding its `Invoice`, kept with its keyboard and the
/// message it replies to; a link to one is minted and holds what it was made with.
#[test]
fn an_invoice_is_sent_and_a_link_is_minted() {
    let fake = FakeTelegram::start();
    fake.deliver(said(4711, None));
    let pass = json!([{"label": "Drift pass", "amount": 100}]);
    let (status, sent) = call(
        &fake,
        "sendInvoice",
        json!({"chat_id": GROUP, "title": "Drift pass", "description": "A month of drifting",
               "payload": "pass-1", "currency": "XTR", "prices": pass, "start_parameter": "drift",
               "reply_parameters": {"message_id": 4711},
               "reply_markup": {"inline_keyboard": [[{"text": "Pay", "pay": true}]]}}),
    );
    assert_eq!(status, 200, "{sent}");
    let message = &sent["result"];
    let id = message["message_id"].as_i64().unwrap();
    assert_eq!(
        message["invoice"],
        json!({"title": "Drift pass", "description": "A month of drifting",
               "start_parameter": "drift", "currency": "XTR", "total_amount": 100})
    );
    assert_eq!(message["reply_to_message"]["message_id"], 4711);
    assert_eq!(
        message["reply_markup"]["inline_keyboard"][0][0]["pay"],
        true
    );
    assert_eq!(fake.message(GROUP, id).as_ref(), Some(message));

    // The total is the sum of the prices, in any currency; tips are within the maximum.
    let (status, sent) = call(
        &fake,
        "sendInvoice",
        json!({"chat_id": GROUP, "title": "Print", "description": "A poster", "payload": "p-2",
               "currency": "EUR", "provider_token": "381764678:TEST:1234",
               "prices": [{"label": "Poster", "amount": 500}, {"label": "Tax", "amount": 125}],
               "max_tip_amount": 300, "suggested_tip_amounts": [100, 200, 300]}),
    );
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["result"]["invoice"]["total_amount"], 625);
    assert_eq!(sent["result"]["invoice"]["start_parameter"], "");

    let made = json!({"business_connection_id": "bc-1", "title": "Drift pass",
                      "description": "A month of drifting", "payload": "pass-1",
                      "currency": "XTR", "prices": pass, "subscription_period": 2_592_000});
    let (status, linked) = call(&fake, "createInvoiceLink", made.clone());
    assert_eq!(status, 200, "{linked}");
    let link = linked["result"].as_str().unwrap();
    assert!(link.starts_with("https://t.me/$"), "{link}");
    assert_eq!(fake.invoice_link(link), Some(made));
    assert_eq!(fake.invoice_link("https://t.me/$nothing"), None);
    let (_, again) = call(
        &fake,
        "createInvoiceLink",
        json!({"title": "Drift pass", "description": "d", "payload": "p", "currency": "XTR",
               "prices": pass}),
    );
    assert_ne!(again["result"].as_str(), Some(link));
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );
}

/// A shipping query and a pre-checkout query the fake delivers are each answered once, with what
/// Telegram needs of the answer.
#[test]
fn shipping_and_pre_checkout_queries_are_answered_once() {
    let fake = FakeTelegram::start();
    fake.deliver_update(
        "shipping_query",
        json!({"id": "sq-1", "from": anna(), "invoice_payload": "order-77",
               "shipping_address": {"country_code": "SE", "state": "", "city": "Exampletown",
                                    "street_line1": "1 Example Street", "street_line2": "",
                                    "post_code": "111 51"}}),
    );
    fake.deliver_update(
        "pre_checkout_query",
        json!({"id": "pq-1", "from": anna(), "currency": "XTR", "total_amount": 100,
               "invoice_payload": "order-77"}),
    );
    assert_eq!(fake.shipping_answer("sq-1"), None);
    assert_eq!(fake.pre_checkout_answer("pq-1"), None);

    // Answered `ok` a shipping query needs its options, and not `ok` it needs its message; a
    // refused answer leaves the query unanswered.
    for (body, said) in [
        (
            json!({"shipping_query_id": "sq-1", "ok": true}),
            "Bad Request: shipping_options is required if ok is True",
        ),
        (
            json!({"shipping_query_id": "sq-1", "ok": true, "shipping_options": []}),
            "Bad Request: shipping_options is required if ok is True",
        ),
        (
            json!({"shipping_query_id": "sq-1", "ok": false}),
            "Bad Request: error_message is required if ok is False",
        ),
    ] {
        assert_eq!(refusal(call(&fake, "answerShippingQuery", body)), said);
    }
    assert_eq!(
        refusal(call(
            &fake,
            "answerPreCheckoutQuery",
            json!({"pre_checkout_query_id": "pq-1", "ok": false})
        )),
        "Bad Request: error_message is required if ok is False"
    );
    assert_eq!(fake.shipping_answer("sq-1"), None);
    assert_eq!(fake.pre_checkout_answer("pq-1"), None);

    let options = json!([{"id": "post", "title": "Post",
                          "prices": [{"label": "Postage", "amount": 500}]}]);
    let shipping = json!({"shipping_query_id": "sq-1", "ok": true, "shipping_options": options});
    assert_eq!(call(&fake, "answerShippingQuery", shipping.clone()).0, 200);
    assert_eq!(fake.shipping_answer("sq-1"), Some(shipping.clone()));
    assert_eq!(
        refusal(call(&fake, "answerShippingQuery", shipping)),
        TOO_OLD
    );
    let checkout = json!({"pre_checkout_query_id": "pq-1", "ok": false,
                          "error_message": "Sold out"});
    assert_eq!(
        call(&fake, "answerPreCheckoutQuery", checkout.clone()).0,
        200
    );
    assert_eq!(fake.pre_checkout_answer("pq-1"), Some(checkout.clone()));
    assert_eq!(
        refusal(call(&fake, "answerPreCheckoutQuery", checkout)),
        TOO_OLD
    );

    // A query the fake did not issue, and one of the other kind, are too old.
    let unknown = json!({"pre_checkout_query_id": "pq-2", "ok": true});
    assert_eq!(
        refusal(call(&fake, "answerPreCheckoutQuery", unknown)),
        TOO_OLD
    );
    let crossed = json!({"pre_checkout_query_id": "sq-1", "ok": true});
    assert_eq!(
        refusal(call(&fake, "answerPreCheckoutQuery", crossed)),
        TOO_OLD
    );
    assert!(fake.invalid_requests().is_empty());
}

/// The bot's Stars are a balance and a list of transactions that seeded payments grow, a refund
/// pays back once, and a subscription's extension is canceled and re-enabled.
#[test]
fn stars_are_seeded_read_refunded_and_a_subscription_is_edited() {
    let fake = FakeTelegram::start();
    let (_, balance) = call(&fake, "getMyStarBalance", json!({}));
    assert_eq!(balance["result"]["amount"], 0);
    fake.seed_star_payment(PRIVATE, "ch-1", 100, false);
    fake.seed_star_payment(PRIVATE, "ch-2", 250, true);
    assert_eq!(fake.star_balance(), 350);
    let (_, balance) = call(&fake, "getMyStarBalance", json!({}));
    assert_eq!(balance["result"]["amount"], 350);

    let (_, all) = call(&fake, "getStarTransactions", json!({}));
    let ids = |answer: &Value| -> Vec<String> {
        answer["result"]["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(ids(&all), ["ch-1", "ch-2"]);
    let first = &all["result"]["transactions"][0];
    assert_eq!(first["source"]["transaction_type"], "invoice_payment");
    assert_eq!(first["source"]["user"]["id"], PRIVATE);
    assert!(first["source"].get("subscription_period").is_none());
    assert_eq!(
        all["result"]["transactions"][1]["source"]["subscription_period"],
        2_592_000
    );
    let (_, page) = call(
        &fake,
        "getStarTransactions",
        json!({"offset": 1, "limit": 1}),
    );
    assert_eq!(ids(&page), ["ch-2"]);
    let (_, page) = call(&fake, "getStarTransactions", json!({"offset": 2}));
    assert_eq!(ids(&page), Vec::<String>::new());

    let refund = json!({"user_id": PRIVATE, "telegram_payment_charge_id": "ch-1"});
    let (status, done) = call(&fake, "refundStarPayment", refund.clone());
    assert_eq!((status, &done["result"]), (200, &json!(true)), "{done}");
    assert_eq!(fake.star_balance(), 250);
    assert!(fake.star_payment("ch-1").unwrap().refunded);
    assert!(!fake.star_payment("ch-2").unwrap().refunded);
    let held = fake.star_transactions();
    assert_eq!(held.len(), 3);
    assert_eq!(held[2]["id"], "ch-1");
    assert_eq!(held[2]["receiver"]["user"]["id"], PRIVATE);
    assert!(held[2].get("source").is_none());
    assert_eq!(
        refusal(call(&fake, "refundStarPayment", refund)),
        "Bad Request: CHARGE_ALREADY_REFUNDED"
    );
    assert_eq!(fake.star_balance(), 250);

    let cancel = json!({"user_id": PRIVATE, "telegram_payment_charge_id": "ch-2",
                        "is_canceled": true});
    assert_eq!(call(&fake, "editUserStarSubscription", cancel).0, 200);
    assert!(fake.star_payment("ch-2").unwrap().is_canceled);
    let enable = json!({"user_id": PRIVATE, "telegram_payment_charge_id": "ch-2",
                        "is_canceled": false});
    assert_eq!(call(&fake, "editUserStarSubscription", enable).0, 200);
    assert!(!fake.star_payment("ch-2").unwrap().is_canceled);
    assert_eq!(fake.star_payment("nothing"), None);
    assert!(fake.invalid_requests().is_empty());
}

/// Telegram's refusals of invoices and charges, and the invoices it takes no part of, which the
/// fake records as invalid.
#[test]
fn payments_are_refused_as_telegram_refuses_them() {
    let fake = FakeTelegram::start();
    let ask = |method: &str, body: Value| refusal(call(&fake, method, body));
    let invoice = |currency: &str, prices: Value| {
        json!({"chat_id": GROUP, "title": "Pass", "description": "A pass", "payload": "p",
               "currency": currency, "prices": prices})
    };
    let two = json!([{"label": "A", "amount": 1}, {"label": "B", "amount": 2}]);
    let one = json!([{"label": "A", "amount": 1}]);
    assert_eq!(
        ask("sendInvoice", invoice("XTR", two.clone())),
        "Bad Request: payments in Telegram Stars must have exactly one price"
    );
    assert_eq!(call(&fake, "sendInvoice", invoice("EUR", two)).0, 200);
    let mut with_token = invoice("XTR", one.clone());
    with_token["provider_token"] = json!("381764678:TEST:1234");
    assert_eq!(
        ask("sendInvoice", with_token),
        "Bad Request: PAYMENT_PROVIDER_INVALID"
    );
    let mut empty_token = invoice("XTR", one.clone());
    empty_token["provider_token"] = json!("");
    assert_eq!(call(&fake, "sendInvoice", empty_token).0, 200);
    let mut elsewhere = invoice("XTR", one.clone());
    elsewhere["chat_id"] = json!(5);
    assert_eq!(ask("sendInvoice", elsewhere), "Bad Request: chat not found");

    let link = |currency: &str, period: i64| {
        json!({"title": "Pass", "description": "A pass", "payload": "p", "currency": currency,
               "prices": one, "subscription_period": period})
    };
    assert_eq!(
        ask("createInvoiceLink", link("XTR", 60)),
        "Bad Request: SUBSCRIPTION_PERIOD_INVALID"
    );
    assert_eq!(
        ask("createInvoiceLink", link("EUR", 2_592_000)),
        "Bad Request: subscription_period requires payments in Telegram Stars"
    );
    assert_eq!(
        call(&fake, "createInvoiceLink", link("XTR", 2_592_000)).0,
        200
    );
    assert!(fake.invalid_requests().is_empty());

    fake.seed_star_payment(PRIVATE, "ch-1", 100, false);
    for (user, charge) in [(PRIVATE, "ch-9"), (5, "ch-1")] {
        let body = json!({"user_id": user, "telegram_payment_charge_id": charge});
        assert_eq!(
            ask("refundStarPayment", body),
            "Bad Request: CHARGE_ID_INVALID"
        );
        let body = json!({"user_id": user, "telegram_payment_charge_id": charge,
                          "is_canceled": true});
        assert_eq!(
            ask("editUserStarSubscription", body),
            "Bad Request: CHARGE_ID_INVALID"
        );
    }
    // A payment that is no subscription has no extension to cancel.
    let body = json!({"user_id": PRIVATE, "telegram_payment_charge_id": "ch-1",
                      "is_canceled": true});
    assert_eq!(
        ask("editUserStarSubscription", body),
        "Bad Request: CHARGE_ID_INVALID"
    );
    assert_eq!(fake.star_balance(), 100);
    assert!(fake.invalid_requests().is_empty());

    // Invalid whatever Telegram would answer.
    let long = "x".repeat(33);
    let mut titled = invoice("EUR", one.clone());
    titled["title"] = json!(long);
    let mut tipped = invoice("EUR", one.clone());
    tipped["max_tip_amount"] = json!(100);
    tipped["suggested_tip_amounts"] = json!([200]);
    let mut unordered = invoice("EUR", one.clone());
    unordered["max_tip_amount"] = json!(100);
    unordered["suggested_tip_amounts"] = json!([50, 50]);
    for (body, why) in [
        (titled, "title is not 1-32 characters"),
        (
            invoice("EUR", json!([{"label": "A"}])),
            "prices holds an item that is no LabeledPrice",
        ),
        (
            invoice("EUR", json!([])),
            "prices is not a non-empty list of LabeledPrice",
        ),
        (
            invoice("euro", one.clone()),
            "currency is not a three-letter code",
        ),
        (
            tipped,
            "suggested_tip_amounts is not at most 4 positive amounts, increasing, within \
             max_tip_amount",
        ),
        (
            unordered,
            "suggested_tip_amounts is not at most 4 positive amounts, increasing, within \
             max_tip_amount",
        ),
    ] {
        assert_eq!(ask("sendInvoice", body), format!("Bad Request: {why}"));
    }
    let business = json!({"business_connection_id": "bc-1", "title": "Pass",
                          "description": "A pass", "payload": "p", "currency": "EUR",
                          "prices": one});
    assert_eq!(
        ask("createInvoiceLink", business),
        "Bad Request: business_connection_id is for payments in Telegram Stars only"
    );
    assert_eq!(fake.invalid_requests().len(), 7);
}

/// A gift of the catalogue is paid for from the bot's balance and owned by its receiver, who
/// is read back through the filters; a Premium subscription is paid and recorded.
#[test]
fn gifts_are_sent_paid_for_and_read_back() {
    let fake = FakeTelegram::start();
    let (_, listed) = call(&fake, "getAvailableGifts", json!({}));
    assert_eq!(listed["result"]["gifts"], json!(recorded_gifts()));
    let ids: Vec<String> = recorded_gifts()
        .iter()
        .map(|g| g["id"].as_str().unwrap().to_string())
        .collect();
    let (heart, bear, cake) = (&ids[0], &ids[1], &ids[2]);
    fake.seed_star_payment(PRIVATE, "fund", 1000, false);

    let entities = json!([{"type": "bold", "offset": 0, "length": 6}]);
    let to_anna = |gift: &str, text: Option<&str>| {
        let mut body = json!({"user_id": PRIVATE, "gift_id": gift});
        if let Some(text) = text {
            body["text"] = json!(text);
            body["text_entities"] = entities.clone();
        }
        body
    };
    assert_eq!(call(&fake, "sendGift", to_anna(cake, None)).0, 200);
    assert_eq!(fake.star_balance(), 750);
    let (status, sent) = call(&fake, "sendGift", to_anna(heart, Some("Thanks a lot")));
    assert_eq!((status, &sent["result"]), (200, &json!(true)), "{sent}");
    assert_eq!(fake.star_balance(), 735);
    let owned = fake.gifts(PRIVATE);
    assert_eq!(owned.len(), 2);
    assert_eq!(owned[1]["type"], "regular");
    assert_eq!(owned[1]["gift"]["id"], json!(heart));
    assert_eq!(owned[1]["text"], "Thanks a lot");
    assert_eq!(owned[1]["entities"], entities);
    assert!(owned[1]["send_date"].as_i64().unwrap() > 0);
    assert!(owned[0].get("text").is_none());

    // A chat owns a gift too, and its upgrade is paid with `pay_for_upgrade`.
    let body = json!({"chat_id": GROUP, "gift_id": bear, "pay_for_upgrade": true});
    assert_eq!(call(&fake, "sendGift", body).0, 200);
    assert_eq!(fake.star_balance(), 610);
    assert_eq!(fake.gifts(GROUP)[0]["prepaid_upgrade_star_count"], 100);
    let spent = fake.star_transactions();
    let last = spent.last().unwrap();
    assert_eq!(
        (last["amount"].clone(), last["receiver"]["type"].clone()),
        (json!(125), json!("chat"))
    );
    assert_eq!(last["receiver"]["chat"]["id"], GROUP);
    assert_eq!(
        spent[spent.len() - 2]["receiver"]["transaction_type"],
        "gift_purchase"
    );
    assert_eq!(spent[spent.len() - 2]["amount"], 15);

    // A Premium subscription: only the three pairs, from the balance.
    let months = |months: i64, stars: i64| {
        json!({"user_id": PRIVATE, "month_count": months, "star_count": stars,
               "text": "Enjoy", "text_entities": entities})
    };
    assert_eq!(
        refusal(call(&fake, "giftPremiumSubscription", months(12, 2500))),
        "Bad Request: BALANCE_TOO_LOW"
    );
    fake.seed_star_payment(PRIVATE, "fund-2", 2000, false);
    assert_eq!(
        call(&fake, "giftPremiumSubscription", months(12, 2500)).0,
        200
    );
    assert_eq!(fake.star_balance(), 110);
    assert_eq!(
        fake.premium_gifts(),
        [
            json!({"user_id": PRIVATE, "month_count": 12, "star_count": 2500, "text": "Enjoy",
                "entities": entities})
        ]
    );
    let last = fake.star_transactions().pop().unwrap();
    assert_eq!(last["receiver"]["premium_subscription_duration"], 12);
    for (months_, stars) in [(3, 1000), (6, 1500)] {
        fake.seed_star_payment(PRIVATE, &format!("fund-{months_}"), stars, false);
        assert_eq!(
            call(&fake, "giftPremiumSubscription", months(months_, stars)).0,
            200
        );
    }
    assert_eq!(fake.premium_gifts().len(), 3);

    // Read back newest first, or dearest first, by what the filters leave and a page at a time.
    let read = |method: &str, mut body: Value, more: Value| {
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let (status, answer) = call(&fake, method, body);
        assert_eq!(status, 200, "{answer}");
        answer["result"].clone()
    };
    let got = |result: &Value| -> Vec<String> {
        result["gifts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["gift"]["id"].as_str().unwrap().to_string())
            .collect()
    };
    let user = json!({"user_id": PRIVATE});
    let result = read("getUserGifts", user.clone(), json!({}));
    assert_eq!(
        (got(&result), result["total_count"].clone()),
        (vec![heart.clone(), cake.clone()], json!(2))
    );
    assert!(result.get("next_offset").is_none());
    let result = read("getUserGifts", user.clone(), json!({"sort_by_price": true}));
    assert_eq!(got(&result), [cake.clone(), heart.clone()]);
    let result = read(
        "getUserGifts",
        user.clone(),
        json!({"exclude_unlimited": true}),
    );
    assert_eq!(got(&result), [cake.as_str()]);
    let result = read(
        "getUserGifts",
        user.clone(),
        json!({"exclude_limited_non_upgradable": true}),
    );
    assert_eq!(got(&result), [heart.as_str()]);
    let result = read(
        "getUserGifts",
        user.clone(),
        json!({"exclude_limited_upgradable": true, "exclude_from_blockchain": true}),
    );
    assert_eq!(got(&result).len(), 2);
    let result = read(
        "getUserGifts",
        user.clone(),
        json!({"exclude_unique": true}),
    );
    assert_eq!(got(&result).len(), 2);
    let result = read("getUserGifts", user.clone(), json!({"limit": 1}));
    assert_eq!(
        (
            got(&result),
            result["total_count"].clone(),
            result["next_offset"].clone()
        ),
        (vec![heart.clone()], json!(2), json!("1"))
    );
    let result = read(
        "getUserGifts",
        user.clone(),
        json!({"limit": 1, "offset": "1"}),
    );
    assert_eq!(got(&result), [cake.as_str()]);
    assert!(result.get("next_offset").is_none());
    let result = read("getUserGifts", user, json!({"offset": ""}));
    assert_eq!(got(&result).len(), 2);

    let chat = json!({"chat_id": GROUP});
    assert_eq!(
        got(&read("getChatGifts", chat.clone(), json!({}))),
        [bear.as_str()]
    );
    assert!(got(&read(
        "getChatGifts",
        chat.clone(),
        json!({"exclude_limited_upgradable": true})
    ))
    .is_empty());
    assert!(got(&read(
        "getChatGifts",
        chat.clone(),
        json!({"exclude_saved": true})
    ))
    .is_empty());
    assert_eq!(
        got(&read(
            "getChatGifts",
            chat.clone(),
            json!({"exclude_unsaved": true})
        ))
        .len(),
        1
    );
    // A private chat is its user's: it owns what the user does.
    assert_eq!(
        got(&read(
            "getChatGifts",
            json!({"chat_id": PRIVATE}),
            json!({})
        ))
        .len(),
        2
    );

    // A unique gift is seeded by its name.
    let pepe = fake.seed_unique_gift("PlushPepe-1", "Plush Pepe", 1);
    assert_eq!(pepe["name"], "PlushPepe-1");
    assert_eq!(
        (pepe["base_name"].clone(), pepe["number"].clone()),
        (json!("Plush Pepe"), json!(1))
    );
    let (_, read) = call(&fake, "getUniqueGift", json!({"name": "PlushPepe-1"}));
    assert_eq!(read["result"], pepe);
    assert_eq!(fake.unique_gift("PlushPepe-1"), Some(pepe));
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );
}

/// A business account's gifts are converted to Stars, upgraded and transferred, each changing
/// what the account and the receiver hold.
#[test]
fn a_business_accounts_gifts_are_converted_upgraded_and_transferred() {
    let fake = FakeTelegram::start();
    let heart = recorded_gifts()[0].clone();
    let bear = recorded_gifts()[1].clone();
    let regular = |gift: &Value, convert: i64| {
        json!({"type": "regular", "gift": gift, "send_date": 1_794_219_000,
               "convert_star_count": convert, "can_be_upgraded": true, "is_saved": true,
               "sender_user": anna()})
    };
    let pepe = fake.seed_unique_gift("PlushPepe-1", "Plush Pepe", 1);
    let unique = json!({"type": "unique", "gift": pepe, "send_date": 1_794_219_100,
                        "can_be_transferred": true, "is_saved": true});
    fake.seed_business_gift("bc-1", "og-heart", regular(&heart, 10));
    fake.seed_business_gift("bc-1", "og-bear", regular(&bear, 20));
    fake.seed_business_gift("bc-1", "og-pepe", unique);
    fake.seed_business_gift("bc-1", "og-bear-2", regular(&bear, 20));
    let held = fake.business_gifts("bc-1");
    assert_eq!(held.len(), 4);
    assert_eq!(held[0]["owned_gift_id"], "og-heart");

    let on = |method: &str, gift: &str, more: Value| {
        let mut body = json!({"business_connection_id": "bc-1", "owned_gift_id": gift});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        call(&fake, method, body)
    };
    // A regular gift is converted, and its Stars are the account's.
    let (status, done) = on("convertGiftToStars", "og-heart", json!({}));
    assert_eq!((status, &done["result"]), (200, &json!(true)), "{done}");
    assert_eq!(fake.business_stars("bc-1"), 10);
    assert_eq!(fake.business_stars("bc-2"), 0);
    assert_eq!(fake.business_gifts("bc-1").len(), 3);
    assert_eq!(
        refusal(on("convertGiftToStars", "og-heart", json!({}))),
        "Bad Request: OWNED_GIFT_NOT_FOUND"
    );

    // A regular gift is upgraded in its place, and the unique gift is known by its name.
    let (status, _) = on(
        "upgradeGift",
        "og-bear",
        json!({"keep_original_details": true, "star_count": 100}),
    );
    assert_eq!(status, 200);
    let upgraded = fake.business_gifts("bc-1")[0].clone();
    assert_eq!(upgraded["type"], "unique");
    assert_eq!(upgraded["owned_gift_id"], "og-bear");
    assert_eq!(upgraded["sender_user"], anna());
    assert_eq!(upgraded["gift"]["gift_id"], bear["id"]);
    let name = upgraded["gift"]["name"].as_str().unwrap();
    assert_eq!(fake.unique_gift(name).as_ref(), Some(&upgraded["gift"]));
    let (_, read) = call(&fake, "getUniqueGift", json!({"name": name}));
    assert_eq!(read["result"], upgraded["gift"]);
    // Without `keep_original_details` the sender is not kept.
    assert_eq!(on("upgradeGift", "og-bear-2", json!({})).0, 200);
    assert!(fake.business_gifts("bc-1")[2].get("sender_user").is_none());

    // A unique gift is transferred to a chat, which then owns it.
    let (status, _) = on(
        "transferGift",
        "og-pepe",
        json!({"new_owner_chat_id": PRIVATE, "star_count": 25}),
    );
    assert_eq!(status, 200);
    assert_eq!(fake.business_gifts("bc-1").len(), 2);
    let moved = fake.gifts(PRIVATE);
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0]["type"], "unique");
    assert_eq!(moved[0]["gift"]["name"], "PlushPepe-1");
    assert!(moved[0].get("owned_gift_id").is_none());
    let (_, read) = call(&fake, "getUserGifts", json!({"user_id": PRIVATE}));
    assert_eq!(read["result"]["gifts"][0]["gift"]["name"], "PlushPepe-1");
    assert_eq!(
        refusal(on(
            "transferGift",
            "og-pepe",
            json!({"new_owner_chat_id": PRIVATE})
        )),
        "Bad Request: OWNED_GIFT_NOT_FOUND"
    );
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );
}

/// Telegram's refusals of gifts, and the requests it takes no part of, which the fake records
/// as invalid.
#[test]
fn gifts_are_refused_as_telegram_refuses_them() {
    let fake = FakeTelegram::start();
    let heart = recorded_gifts()[0]["id"].as_str().unwrap().to_string();
    let ask = |method: &str, body: Value| refusal(call(&fake, method, body));

    for body in [
        json!({"gift_id": heart}),
        json!({"gift_id": heart, "user_id": PRIVATE, "chat_id": GROUP}),
    ] {
        assert_eq!(
            ask("sendGift", body),
            "Bad Request: exactly one of user_id and chat_id must be specified"
        );
    }
    assert_eq!(
        ask(
            "sendGift",
            json!({"user_id": PRIVATE, "gift_id": "nothing"})
        ),
        "Bad Request: invalid gift_id"
    );
    assert_eq!(
        ask("sendGift", json!({"user_id": 5, "gift_id": heart})),
        "Bad Request: user not found"
    );
    assert_eq!(
        ask("sendGift", json!({"chat_id": 5, "gift_id": heart})),
        "Bad Request: chat not found"
    );
    assert_eq!(
        ask("sendGift", json!({"user_id": PRIVATE, "gift_id": heart})),
        "Bad Request: BALANCE_TOO_LOW"
    );
    fake.seed_star_payment(PRIVATE, "fund", 20, false);
    let body = json!({"user_id": PRIVATE, "gift_id": recorded_gifts()[1]["id"],
                      "pay_for_upgrade": true});
    assert_eq!(ask("sendGift", body), "Bad Request: BALANCE_TOO_LOW");
    assert_eq!(fake.star_balance(), 20);
    assert!(fake.gifts(PRIVATE).is_empty());

    for (months, stars) in [(3, 1500), (4, 1000), (12, 1000), (6, 1000)] {
        let body = json!({"user_id": PRIVATE, "month_count": months, "star_count": stars});
        assert_eq!(
            ask("giftPremiumSubscription", body),
            "Bad Request: invalid month_count or star_count for a Telegram Premium subscription",
            "{months}/{stars}"
        );
    }
    let body = json!({"user_id": PRIVATE, "month_count": 3, "star_count": 1000});
    assert_eq!(
        ask("giftPremiumSubscription", body),
        "Bad Request: BALANCE_TOO_LOW"
    );
    assert!(fake.premium_gifts().is_empty());
    assert_eq!(
        ask("getUniqueGift", json!({"name": "Nothing-1"})),
        "Bad Request: STARGIFT_SLUG_INVALID"
    );
    assert_eq!(
        ask("getUserGifts", json!({"user_id": 5})),
        "Bad Request: user not found"
    );
    assert_eq!(
        ask("getChatGifts", json!({"chat_id": 5})),
        "Bad Request: chat not found"
    );
    assert!(fake.invalid_requests().is_empty());

    // What an account does not own, and what a gift's kind does not allow.
    let regular = json!({"type": "regular", "gift": recorded_gifts()[0], "send_date": 1});
    let pepe = fake.seed_unique_gift("PlushPepe-1", "Plush Pepe", 1);
    let unique = json!({"type": "unique", "gift": pepe, "send_date": 1});
    fake.seed_business_gift("bc-1", "og-regular", regular);
    fake.seed_business_gift("bc-1", "og-unique", unique);
    let on = |method: &str, connection: &str, gift: &str| {
        let mut body = json!({"business_connection_id": connection, "owned_gift_id": gift});
        if method == "transferGift" {
            body["new_owner_chat_id"] = json!(PRIVATE);
        }
        ask(method, body)
    };
    for method in ["convertGiftToStars", "upgradeGift", "transferGift"] {
        assert_eq!(
            on(method, "bc-1", "og-nothing"),
            "Bad Request: OWNED_GIFT_NOT_FOUND",
            "{method}"
        );
        assert_eq!(
            on(method, "bc-2", "og-regular"),
            "Bad Request: BUSINESS_CONNECTION_INVALID",
            "{method}"
        );
    }
    for method in ["convertGiftToStars", "upgradeGift"] {
        assert_eq!(
            on(method, "bc-1", "og-unique"),
            "Bad Request: the gift is not a regular gift",
            "{method}"
        );
    }
    assert_eq!(
        on("transferGift", "bc-1", "og-regular"),
        "Bad Request: the gift is not a unique gift"
    );
    let body = json!({"business_connection_id": "bc-1", "owned_gift_id": "og-unique",
                      "new_owner_chat_id": 5});
    assert_eq!(ask("transferGift", body), "Bad Request: chat not found");
    assert_eq!(fake.business_gifts("bc-1").len(), 2);
    assert!(fake.gifts(PRIVATE).is_empty());
    assert!(fake.invalid_requests().is_empty());

    // Invalid whatever Telegram would answer.
    let text = "x".repeat(129);
    let long = json!({"user_id": PRIVATE, "gift_id": heart, "text": text});
    assert_eq!(
        ask("sendGift", long),
        "Bad Request: text is over 128 characters"
    );
    for (body, why) in [
        (
            json!({"user_id": PRIVATE, "limit": 0}),
            "limit is not 1-100",
        ),
        (
            json!({"user_id": PRIVATE, "limit": 101}),
            "limit is not 1-100",
        ),
        (
            json!({"user_id": PRIVATE, "offset": "abc"}),
            "offset is not one an answer gave",
        ),
    ] {
        assert_eq!(ask("getUserGifts", body), format!("Bad Request: {why}"));
    }
    assert_eq!(
        ask("getStarTransactions", json!({"limit": 101})),
        "Bad Request: limit is not 1-100"
    );
    assert_eq!(
        ask("getStarTransactions", json!({"offset": -1})),
        "Bad Request: offset is not a number of transactions"
    );
    assert_eq!(fake.invalid_requests().len(), 6);
}

/// Another user whose business account the bot acts for.
const BERTIL: i64 = 222_222_222;

/// The five flags of `AcceptedGiftTypes`.
fn gift_types(unlimited: bool) -> Value {
    json!({"unlimited_gifts": unlimited, "limited_gifts": false, "unique_gifts": true,
           "premium_subscription": false, "gifts_from_channels": true})
}

/// A message of `from` in their private chat `chat`, as a `business_message` update carries it
/// for the connection `connection`.
fn business_message(id: i64, chat: i64, from: i64, connection: &str) -> Value {
    json!({"message_id": id,
           "from": {"id": from, "is_bot": from == BOT_ID, "first_name": format!("User {from}")},
           "chat": {"id": chat, "first_name": "Anna", "type": "private"},
           "date": 1_794_219_000 + id, "text": format!("message {id}"),
           "business_connection_id": connection})
}

/// A business account is acted for over raw requests: its connection is read, a message read and
/// deleted, its name, username, bio, photos and gift settings set (a photo by an `attach://`
/// part), its Stars moved to the bot, its gifts paged and deleted, and a story posted by upload,
/// edited with a video by file id, reposted onto another account and deleted. After each the
/// fake holds what it left.
#[test]
fn a_business_account_is_acted_for_and_its_stories_are_held() {
    let fake = FakeTelegram::start();
    let connection = fake.seed_business_connection("bc-1", PRIVATE, BUSINESS_RIGHTS, 300);
    assert_eq!(connection["id"], "bc-1");
    assert_eq!(connection["user"]["id"], PRIVATE);
    assert_eq!(connection["user_chat_id"], PRIVATE);
    assert_eq!(connection["is_enabled"], true);
    for right in BUSINESS_RIGHTS {
        assert_eq!(connection["rights"][right], true, "{right}");
    }
    let start = fake.business_account("bc-1").unwrap();
    assert_eq!((start.first_name.as_str(), start.stars), ("Anna", 300));
    assert!(fake.business_account("bc-2").is_none());

    let ask = |method: &str, body: Value| {
        let body = with(json!({"business_connection_id": "bc-1"}), body);
        let (status, answer) = call(&fake, method, body);
        assert_eq!(status, 200, "{method}: {answer}");
        answer["result"].clone()
    };
    assert_eq!(ask("getBusinessConnection", json!({})), connection);

    // A message that came through the connection is marked read once, and deleted with the
    // others of its chat; one of another connection stays.
    for (id, connection) in [(5, "bc-1"), (6, "bc-1"), (7, "bc-2")] {
        fake.deliver_update(
            "business_message",
            business_message(id, PRIVATE, PRIVATE, connection),
        );
    }
    let read = json!({"chat_id": PRIVATE, "message_id": 5});
    assert_eq!(ask("readBusinessMessage", read.clone()), json!(true));
    assert_eq!(ask("readBusinessMessage", read), json!(true));
    assert_eq!(fake.business_account("bc-1").unwrap().read, [(PRIVATE, 5)]);
    assert_eq!(
        ask("deleteBusinessMessages", json!({"message_ids": [5, 6]})),
        json!(true)
    );
    assert!(fake.message(PRIVATE, 5).is_none() && fake.message(PRIVATE, 6).is_none());
    assert!(fake.message(PRIVATE, 7).is_some());

    // The name, username and bio are kept, and the optional ones cleared by an empty or no value.
    assert_eq!(
        ask(
            "setBusinessAccountName",
            json!({"first_name": "Anna-Karin", "last_name": "Berg"})
        ),
        json!(true)
    );
    ask(
        "setBusinessAccountUsername",
        json!({"username": "annakarin"}),
    );
    ask(
        "setBusinessAccountBio",
        json!({"bio": "Bakery, Gothenburg"}),
    );
    let account = fake.business_account("bc-1").unwrap();
    assert_eq!(account.first_name, "Anna-Karin");
    assert_eq!(account.last_name.as_deref(), Some("Berg"));
    assert_eq!(account.username.as_deref(), Some("annakarin"));
    assert_eq!(account.bio.as_deref(), Some("Bakery, Gothenburg"));
    ask("setBusinessAccountName", json!({"first_name": "Anna"}));
    ask("setBusinessAccountUsername", json!({"username": ""}));
    ask("setBusinessAccountBio", json!({}));
    let account = fake.business_account("bc-1").unwrap();
    assert_eq!(account.first_name, "Anna");
    assert_eq!(
        (account.last_name, account.username, account.bio),
        (None, None, None)
    );

    // A main and a public profile photo, each an upload the `photo` refers to.
    let bytes = png();
    let upload = |public: bool| {
        let photo = json!({"type": "static", "photo": "attach://file0"}).to_string();
        let mut parts = vec![
            Part::Field("business_connection_id", "bc-1"),
            Part::Field("photo", &photo),
            Part::File("file0", &bytes),
        ];
        if public {
            parts.push(Part::Field("is_public", "true"));
        }
        let (content_type, body) = multipart(&parts);
        post(
            &fake,
            "setBusinessAccountProfilePhoto",
            &content_type,
            &body,
        )
    };
    assert_eq!(upload(false).1["result"], json!(true));
    let account = fake.business_account("bc-1").unwrap();
    let main = account.main_photo.unwrap();
    assert_eq!((main.animated, main.bytes), (false, bytes.clone()));
    assert!(account.public_photo.is_none());
    assert_eq!(upload(true).1["result"], json!(true));
    let account = fake.business_account("bc-1").unwrap();
    assert_eq!(account.public_photo.unwrap().bytes, bytes);
    assert!(account.main_photo.is_some());
    ask(
        "removeBusinessAccountProfilePhoto",
        json!({"is_public": true}),
    );
    let account = fake.business_account("bc-1").unwrap();
    assert!(account.public_photo.is_none() && account.main_photo.is_some());
    ask("removeBusinessAccountProfilePhoto", json!({}));
    assert!(fake.business_account("bc-1").unwrap().main_photo.is_none());

    // The gift settings are kept as sent.
    ask(
        "setBusinessAccountGiftSettings",
        json!({"show_gift_button": true, "accepted_gift_types": gift_types(true)}),
    );
    let account = fake.business_account("bc-1").unwrap();
    assert!(account.show_gift_button);
    assert_eq!(account.accepted_gift_types, Some(gift_types(true)));

    // Stars move from the account to the bot, as a transaction the bot received.
    assert_eq!(
        ask("getBusinessAccountStarBalance", json!({})),
        json!({"amount": 300, "nanostar_amount": 0})
    );
    assert_eq!(
        ask("transferBusinessAccountStars", json!({"star_count": 120})),
        json!(true)
    );
    assert_eq!(
        (fake.business_stars("bc-1"), fake.star_balance()),
        (180, 120)
    );
    assert_eq!(
        ask("getBusinessAccountStarBalance", json!({}))["amount"],
        180
    );
    let moved = fake.star_transactions();
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0]["amount"], 120);
    assert_eq!(
        moved[0]["source"]["transaction_type"],
        "business_account_transfer"
    );
    assert_eq!(moved[0]["source"]["user"]["id"], PRIVATE);

    // The gifts are paged newest first by the filters, and one is deleted for no Stars.
    let heart = recorded_gifts()[0].clone();
    for (id, convert) in [("og-1", 1), ("og-2", 2), ("og-3", 3)] {
        let gift = json!({"type": "regular", "gift": heart, "send_date": 1_794_219_000,
                          "convert_star_count": convert, "is_saved": id != "og-2"});
        fake.seed_business_gift("bc-1", id, gift);
    }
    let ids = |page: &Value| -> Vec<Value> {
        page["gifts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["owned_gift_id"].clone())
            .collect()
    };
    let all = ask("getBusinessAccountGifts", json!({}));
    assert_eq!(all["total_count"], 3);
    assert_eq!(ids(&all), ["og-3", "og-2", "og-1"]);
    let first = ask("getBusinessAccountGifts", json!({"limit": 2}));
    assert_eq!(
        (ids(&first), &first["next_offset"]),
        (vec![json!("og-3"), json!("og-2")], &json!("2"))
    );
    let rest = ask(
        "getBusinessAccountGifts",
        json!({"limit": 2, "offset": "2"}),
    );
    assert_eq!(ids(&rest), ["og-1"]);
    assert!(rest.get("next_offset").is_none());
    let unsaved = ask("getBusinessAccountGifts", json!({"exclude_saved": true}));
    assert_eq!(
        (ids(&unsaved), &unsaved["total_count"]),
        (vec![json!("og-2")], &json!(1))
    );
    assert_eq!(
        ask(
            "deleteBusinessAccountGift",
            json!({"owned_gift_id": "og-2"})
        ),
        json!(true)
    );
    let held: Vec<Value> = fake
        .business_gifts("bc-1")
        .iter()
        .map(|g| g["owned_gift_id"].clone())
        .collect();
    assert_eq!(held, ["og-1", "og-3"]);
    assert_eq!(fake.business_stars("bc-1"), 180);

    // A story is posted with an upload, and holds what it was posted with.
    let areas = json!([{"position": {"x_percentage": 50.0, "y_percentage": 25.0,
                                     "width_percentage": 20.0, "height_percentage": 10.0,
                                     "rotation_angle": 0.0, "corner_radius_percentage": 3.0},
                        "type": {"type": "link", "url": "https://example.com/open"}}]);
    let (content_type, body) = multipart(&[
        Part::Field("business_connection_id", "bc-1"),
        Part::Field(
            "content",
            &json!({"type": "photo", "photo": "attach://file0"}).to_string(),
        ),
        Part::Field("active_period", "86400"),
        Part::Field("caption", "Open today"),
        Part::Field("parse_mode", "HTML"),
        Part::Field("areas", &areas.to_string()),
        Part::Field("post_to_chat_page", "true"),
        Part::File("file0", &bytes),
    ]);
    let (status, posted) = post(&fake, "postStory", &content_type, &body);
    assert_eq!(status, 200, "{posted}");
    let story = posted["result"].clone();
    assert_eq!(story["chat"]["id"], PRIVATE);
    let id = story["id"].as_i64().unwrap();
    let held = fake.business_account("bc-1").unwrap().stories;
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].id, &held[0].story), (id, &story));
    assert_eq!(
        (held[0].content.kind.as_str(), &held[0].content.bytes),
        ("photo", &bytes)
    );
    assert_eq!(held[0].caption.as_deref(), Some("Open today"));
    assert_eq!(held[0].parse_mode.as_deref(), Some("HTML"));
    assert_eq!(held[0].areas, Some(areas));
    assert_eq!(held[0].entities, None);
    assert_eq!(
        (
            held[0].active_period,
            held[0].post_to_chat_page,
            held[0].protect_content
        ),
        (86400, true, false)
    );

    // An edit replaces the content (a video by file id), the caption and the areas.
    fake.seed_file("video-id", b"the video");
    let edited = ask(
        "editStory",
        json!({"story_id": id, "content": {"type": "video", "video": "video-id"},
               "caption": "Closed"}),
    );
    assert_eq!(edited, story);
    let held = fake.business_account("bc-1").unwrap().stories;
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].content.kind, "video");
    assert_eq!(held[0].content.file_id, "video-id");
    assert_eq!(held[0].content.bytes, b"the video");
    assert_eq!(held[0].caption.as_deref(), Some("Closed"));
    assert_eq!(
        (held[0].parse_mode.clone(), held[0].areas.clone()),
        (None, None)
    );
    assert_eq!(held[0].active_period, 86400);

    // The story is reposted onto another account, from the chat of the first account's user.
    fake.seed_business_connection("bc-2", BERTIL, BUSINESS_RIGHTS, 0);
    let (status, reposted) = call(
        &fake,
        "repostStory",
        json!({"business_connection_id": "bc-2", "from_chat_id": PRIVATE, "from_story_id": id,
               "active_period": 43200, "protect_content": true}),
    );
    assert_eq!(status, 200, "{reposted}");
    assert_eq!(reposted["result"]["chat"]["id"], BERTIL);
    let copy_id = reposted["result"]["id"].as_i64().unwrap();
    assert_ne!(copy_id, id);
    let copies = fake.business_account("bc-2").unwrap().stories;
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].id, copy_id);
    assert_eq!(copies[0].content, held[0].content);
    assert_eq!(copies[0].caption.as_deref(), Some("Closed"));
    assert_eq!(
        (
            copies[0].active_period,
            copies[0].post_to_chat_page,
            copies[0].protect_content
        ),
        (43200, false, true)
    );

    // A story is deleted from its own account only.
    assert_eq!(ask("deleteStory", json!({"story_id": id})), json!(true));
    assert!(fake.business_account("bc-1").unwrap().stories.is_empty());
    assert_eq!(fake.business_account("bc-2").unwrap().stories.len(), 1);
    let (status, _) = call(
        &fake,
        "deleteStory",
        json!({"business_connection_id": "bc-2", "story_id": copy_id}),
    );
    assert_eq!(status, 200);
    assert!(fake.business_account("bc-2").unwrap().stories.is_empty());
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );
}

const NO_CONNECTION: &str = "Bad Request: BUSINESS_CONNECTION_INVALID";
const NO_RIGHT: &str =
    "Bad Request: the business connection lacks the business bot right this method requires";
const NO_STORY: &str = "Bad Request: STORY_ID_INVALID";

/// Telegram's refusals of business accounts and stories, and the requests it takes no part of,
/// which the fake records as invalid.
#[test]
fn business_accounts_are_refused_as_telegram_refuses_them() {
    let fake = FakeTelegram::start();
    fake.seed_business_connection("bc-1", PRIVATE, BUSINESS_RIGHTS, 50);
    let ask = |method: &str, body: Value| refusal(call(&fake, method, body));
    let on =
        |connection: &str, body: Value| with(json!({"business_connection_id": connection}), body);
    let photo = json!({"type": "static", "photo": "https://example.com/a.png"});
    let content = json!({"type": "photo", "photo": "https://example.com/a.jpg"});
    // Each method, a body that is valid for it, and the one right it needs.
    let methods = [
        (
            "readBusinessMessage",
            "can_read_messages",
            json!({"chat_id": PRIVATE, "message_id": 5}),
        ),
        (
            "setBusinessAccountName",
            "can_edit_name",
            json!({"first_name": "Anna"}),
        ),
        (
            "setBusinessAccountUsername",
            "can_edit_username",
            json!({"username": "anna"}),
        ),
        (
            "setBusinessAccountBio",
            "can_edit_bio",
            json!({"bio": "Hej"}),
        ),
        (
            "setBusinessAccountProfilePhoto",
            "can_edit_profile_photo",
            json!({"photo": photo}),
        ),
        (
            "removeBusinessAccountProfilePhoto",
            "can_edit_profile_photo",
            json!({}),
        ),
        (
            "setBusinessAccountGiftSettings",
            "can_change_gift_settings",
            json!({"show_gift_button": true, "accepted_gift_types": gift_types(true)}),
        ),
        (
            "getBusinessAccountStarBalance",
            "can_view_gifts_and_stars",
            json!({}),
        ),
        (
            "transferBusinessAccountStars",
            "can_transfer_stars",
            json!({"star_count": 1}),
        ),
        (
            "getBusinessAccountGifts",
            "can_view_gifts_and_stars",
            json!({}),
        ),
        (
            "deleteBusinessAccountGift",
            "can_convert_gifts_to_stars",
            json!({"owned_gift_id": "og"}),
        ),
        (
            "convertGiftToStars",
            "can_convert_gifts_to_stars",
            json!({"owned_gift_id": "og"}),
        ),
        (
            "upgradeGift",
            "can_transfer_and_upgrade_gifts",
            json!({"owned_gift_id": "og"}),
        ),
        (
            "transferGift",
            "can_transfer_and_upgrade_gifts",
            json!({"owned_gift_id": "og", "new_owner_chat_id": PRIVATE}),
        ),
        (
            "postStory",
            "can_manage_stories",
            json!({"content": content, "active_period": 86400}),
        ),
        (
            "repostStory",
            "can_manage_stories",
            json!({"from_chat_id": PRIVATE, "from_story_id": 1, "active_period": 86400}),
        ),
        (
            "editStory",
            "can_manage_stories",
            json!({"story_id": 1, "content": content}),
        ),
        ("deleteStory", "can_manage_stories", json!({"story_id": 1})),
    ];
    for (method, body) in [
        ("deleteBusinessMessages", json!({"message_ids": [5]})),
        ("getBusinessConnection", json!({})),
    ] {
        assert_eq!(
            ask(method, on("bc-nobody", body)),
            NO_CONNECTION,
            "{method}"
        );
    }
    // Deleting takes a right: one of two, and the second for a message the bot did not send.
    fake.seed_business_connection("bc-none", BERTIL, &[], 0);
    assert_eq!(
        ask(
            "deleteBusinessMessages",
            on("bc-none", json!({"message_ids": [5]}))
        ),
        NO_RIGHT
    );
    // The connection is one to read, and needs no right.
    let (status, read) = call(&fake, "getBusinessConnection", on("bc-none", json!({})));
    assert_eq!((status, &read["result"]["id"]), (200, &json!("bc-none")));

    // A message the connection does not hold is not found, to read or to delete.
    fake.deliver_update(
        "business_message",
        business_message(5, PRIVATE, PRIVATE, "bc-other"),
    );
    fake.deliver_update(
        "business_message",
        business_message(6, PRIVATE, PRIVATE, "bc-1"),
    );
    for message in [5, 99] {
        let body = on("bc-1", json!({"chat_id": PRIVATE, "message_id": message}));
        assert_eq!(
            ask("readBusinessMessage", body),
            "Bad Request: message not found"
        );
        let body = on("bc-1", json!({"message_ids": [6, message]}));
        assert_eq!(
            ask("deleteBusinessMessages", body),
            "Bad Request: message to delete not found"
        );
    }
    assert_eq!(
        ask(
            "readBusinessMessage",
            on("bc-1", json!({"chat_id": 5, "message_id": 6}))
        ),
        "Bad Request: chat not found"
    );
    assert!(fake.message(PRIVATE, 6).is_some());
    assert!(fake.business_account("bc-1").unwrap().read.is_empty());

    // A message the bot sent takes either right, any other message the right to delete all.
    fake.seed_business_connection("bc-own", PRIVATE, &["can_delete_sent_messages"], 0);
    fake.seed_business_connection("bc-all", PRIVATE, &["can_delete_all_messages"], 0);
    for (id, from) in [(11, PRIVATE), (12, BOT_ID), (13, PRIVATE), (14, BOT_ID)] {
        for connection in ["bc-own", "bc-all"] {
            let id = if connection == "bc-own" { id } else { id + 10 };
            fake.deliver_update(
                "business_message",
                business_message(id, PRIVATE, from, connection),
            );
        }
    }
    assert_eq!(
        ask(
            "deleteBusinessMessages",
            on("bc-own", json!({"message_ids": [11]}))
        ),
        NO_RIGHT
    );
    assert_eq!(
        ask(
            "deleteBusinessMessages",
            on("bc-own", json!({"message_ids": [12, 13]}))
        ),
        NO_RIGHT
    );
    assert!(fake.message(PRIVATE, 11).is_some() && fake.message(PRIVATE, 12).is_some());
    for (connection, ids) in [
        ("bc-own", json!([12, 14])),
        ("bc-all", json!([21, 22, 23, 24])),
    ] {
        let (status, done) = call(
            &fake,
            "deleteBusinessMessages",
            on(connection, json!({"message_ids": ids})),
        );
        assert_eq!(
            (status, &done["result"]),
            (200, &json!(true)),
            "{connection}: {done}"
        );
    }
    for id in [12, 14, 21, 22, 23, 24] {
        assert!(fake.message(PRIVATE, id).is_none(), "{id}");
    }
    assert!(fake.message(PRIVATE, 11).is_some() && fake.message(PRIVATE, 13).is_some());

    // The account owns a gift and 50 Stars; it has no more to give or to transfer.
    let gift = json!({"type": "regular", "gift": recorded_gifts()[0], "send_date": 1});
    fake.seed_business_gift("bc-1", "og-1", gift);
    assert_eq!(
        ask(
            "deleteBusinessAccountGift",
            on("bc-1", json!({"owned_gift_id": "og-nothing"}))
        ),
        "Bad Request: OWNED_GIFT_NOT_FOUND"
    );
    assert_eq!(
        ask(
            "transferBusinessAccountStars",
            on("bc-1", json!({"star_count": 51}))
        ),
        "Bad Request: BALANCE_TOO_LOW"
    );
    assert_eq!((fake.business_stars("bc-1"), fake.star_balance()), (50, 0));
    assert!(fake.star_transactions().is_empty());
    // Only a regular gift that is not limited and was not refunded is deleted.
    let gifts = recorded_gifts();
    assert!(gifts[0].get("total_count").is_none() && gifts[1].get("total_count").is_some());
    let limited = json!({"type": "regular", "gift": gifts[1], "send_date": 1});
    let refunded =
        json!({"type": "regular", "gift": gifts[0], "send_date": 1, "was_refunded": true});
    let pepe = fake.seed_unique_gift("PlushPepe-1", "Plush Pepe", 1);
    let unique = json!({"type": "unique", "gift": pepe, "send_date": 1});
    fake.seed_business_gift("bc-1", "og-limited", limited);
    fake.seed_business_gift("bc-1", "og-refunded", refunded);
    fake.seed_business_gift("bc-1", "og-unique", unique);
    for (id, refused) in [
        ("og-limited", "Bad Request: the gift is limited"),
        ("og-refunded", "Bad Request: the gift was refunded"),
        ("og-unique", "Bad Request: the gift is not a regular gift"),
    ] {
        assert_eq!(
            ask(
                "deleteBusinessAccountGift",
                on("bc-1", json!({"owned_gift_id": id}))
            ),
            refused,
            "{id}"
        );
    }
    assert_eq!(fake.business_gifts("bc-1").len(), 4);

    // Each method refuses a connection it does not hold, and one without the one right it needs,
    // whatever other rights the connection grants; with only that right it is not refused for it.
    for (method, right, body) in &methods {
        assert_eq!(
            ask(method, on("bc-nobody", body.clone())),
            NO_CONNECTION,
            "{method}"
        );
        fake.seed_business_connection("bc-none", BERTIL, &[], 0);
        assert_eq!(
            ask(method, on("bc-none", body.clone())),
            NO_RIGHT,
            "{method}"
        );
        let others: Vec<&str> = BUSINESS_RIGHTS
            .iter()
            .copied()
            .filter(|r| r != right)
            .collect();
        fake.seed_business_connection("bc-other", BERTIL, &others, 50);
        assert_eq!(
            ask(method, on("bc-other", body.clone())),
            NO_RIGHT,
            "{method}"
        );
        fake.seed_business_connection("bc-only", BERTIL, &[*right], 50);
        let (status, answer) = call(&fake, method, on("bc-only", body.clone()));
        let refused = if status == 200 {
            String::new()
        } else {
            refusal((status, answer))
        };
        assert_ne!(refused, NO_RIGHT, "{method} with only {right}");
    }

    // A story the account does not hold, and a period Telegram does not take.
    for (method, body) in [
        ("editStory", json!({"story_id": 404, "content": content})),
        ("deleteStory", json!({"story_id": 404})),
        (
            "repostStory",
            json!({"from_chat_id": PRIVATE, "from_story_id": 404, "active_period": 86400}),
        ),
    ] {
        assert_eq!(ask(method, on("bc-1", body)), NO_STORY, "{method}");
    }
    fake.seed_business_connection("bc-2", BERTIL, BUSINESS_RIGHTS, 0);
    let posted = call(
        &fake,
        "postStory",
        on("bc-2", json!({"content": content, "active_period": 21600})),
    );
    assert_eq!(posted.0, 200, "{}", posted.1);
    let story = posted.1["result"]["id"].as_i64().unwrap();
    // Nobody's account is that of the chat, and the account of a chat has no story of that id.
    let from = |chat: i64, story: i64| {
        on(
            "bc-1",
            json!({"from_chat_id": chat, "from_story_id": story, "active_period": 86400}),
        )
    };
    assert_eq!(ask("repostStory", from(5, story)), NO_STORY);
    assert_eq!(ask("repostStory", from(PRIVATE, story)), NO_STORY);
    // Both accounts need the right to manage stories to repost.
    fake.seed_business_connection("bc-2", BERTIL, &[], 0);
    assert_eq!(ask("repostStory", from(BERTIL, story)), NO_RIGHT);
    for period in [0, 3600, 21601, 172801] {
        for method in ["postStory", "repostStory"] {
            let body = match method {
                "postStory" => json!({"content": content, "active_period": period}),
                _ => json!({"from_chat_id": PRIVATE, "from_story_id": 1, "active_period": period}),
            };
            assert_eq!(
                ask(method, on("bc-1", body)),
                "Bad Request: active_period must be one of 21600, 43200, 86400 and 172800",
                "{method} {period}"
            );
        }
    }
    let body = on(
        "bc-1",
        json!({"content": {"type": "video", "video": "nothing"}, "active_period": 86400}),
    );
    assert_eq!(ask("postStory", body), "Bad Request: invalid file_id");
    assert!(fake.business_account("bc-1").unwrap().stories.is_empty());
    assert!(
        fake.invalid_requests().is_empty(),
        "{:?}",
        fake.invalid_requests()
    );

    // Invalid whatever Telegram would answer: each is recorded, with why.
    let (status, posted) = call(
        &fake,
        "postStory",
        on("bc-1", json!({"content": content, "active_period": 86400})),
    );
    assert_eq!(status, 200, "{posted}");
    let held = posted["result"]["id"].as_i64().unwrap();
    let ids_up_to = |n: i64| (1..=n).collect::<Vec<_>>();
    let name = |n: usize| "n".repeat(n);
    let story = |content: Value| json!({"content": content, "active_period": 86400});
    let invalid = [
        (
            "deleteBusinessMessages",
            json!({"message_ids": []}),
            "message_ids is not a list of 1-100 message ids",
        ),
        (
            "deleteBusinessMessages",
            json!({"message_ids": ids_up_to(101)}),
            "message_ids is not a list of 1-100 message ids",
        ),
        (
            "deleteBusinessMessages",
            json!({"message_ids": [6, "six"]}),
            "message_ids is not a list of 1-100 message ids",
        ),
        (
            "setBusinessAccountName",
            json!({"first_name": ""}),
            "first_name is empty",
        ),
        (
            "setBusinessAccountName",
            json!({"first_name": name(65)}),
            "first_name is over 64 characters",
        ),
        (
            "setBusinessAccountName",
            json!({"first_name": "Anna", "last_name": name(65)}),
            "last_name is over 64 characters",
        ),
        (
            "setBusinessAccountUsername",
            json!({"username": name(33)}),
            "username is over 32 characters",
        ),
        (
            "setBusinessAccountBio",
            json!({"bio": name(141)}),
            "bio is over 140 characters",
        ),
        (
            "transferBusinessAccountStars",
            json!({"star_count": 0}),
            "star_count is not 1-10000",
        ),
        (
            "transferBusinessAccountStars",
            json!({"star_count": 10001}),
            "star_count is not 1-10000",
        ),
        (
            "getBusinessAccountGifts",
            json!({"limit": 0}),
            "limit is not 1-100",
        ),
        (
            "getBusinessAccountGifts",
            json!({"limit": 101}),
            "limit is not 1-100",
        ),
        (
            "getBusinessAccountGifts",
            json!({"offset": "abc"}),
            "offset is not one an answer gave",
        ),
        (
            "setBusinessAccountProfilePhoto",
            json!({"photo": {"type": "round", "photo": "x"}}),
            "photo.type is neither static nor animated",
        ),
        (
            "setBusinessAccountProfilePhoto",
            json!({"photo": {"type": "animated", "photo": "x"}}),
            "photo.animation is no file",
        ),
        (
            "setBusinessAccountProfilePhoto",
            json!({"photo": {"type": "static", "photo": "/srv/a.png"}}),
            "a path on a disk is no file: /srv/a.png",
        ),
        (
            "postStory",
            story(json!({"type": "audio", "photo": "x"})),
            "content.type is neither photo nor video",
        ),
        (
            "postStory",
            story(json!({"type": "video", "photo": "x"})),
            "content.video is no file",
        ),
        (
            "postStory",
            story(json!({"type": "photo", "photo": "/srv/a.jpg"})),
            "a path on a disk is no file: /srv/a.jpg",
        ),
        (
            "editStory",
            json!({"story_id": held, "content": {"type": "audio"}}),
            "content.type is neither photo nor video",
        ),
    ];
    for flag in [
        "unlimited_gifts",
        "limited_gifts",
        "unique_gifts",
        "premium_subscription",
        "gifts_from_channels",
    ] {
        let mut types = gift_types(true);
        types.as_object_mut().unwrap().remove(flag);
        let body = json!({"show_gift_button": true, "accepted_gift_types": types});
        assert_eq!(
            ask("setBusinessAccountGiftSettings", on("bc-1", body)),
            format!("Bad Request: accepted_gift_types has no `{flag}`")
        );
    }
    let mut types = gift_types(true);
    types["limited_gifts"] = json!("no");
    let body = json!({"show_gift_button": true, "accepted_gift_types": types});
    assert_eq!(
        ask("setBusinessAccountGiftSettings", on("bc-1", body)),
        "Bad Request: accepted_gift_types has no `limited_gifts`"
    );
    assert_eq!(fake.invalid_requests().len(), 6);
    for (method, body, why) in &invalid {
        assert_eq!(
            ask(method, on("bc-1", body.clone())),
            format!("Bad Request: {why}"),
            "{method}"
        );
    }
    assert_eq!(fake.invalid_requests().len(), 6 + invalid.len());
    // The edit that was refused left the story as it was posted.
    let stories = fake.business_account("bc-1").unwrap().stories;
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].content.kind, "photo");
}

/// What Telegram answers a `rich_message` that holds none or more than one of `html`, `markdown`
/// and `blocks`.
const RICH_INVALID: &str =
    "Bad Request: rich_message must have exactly one of html, markdown and blocks";

/// A rich message is held with the `InputRichMessage` it was sent from, its `media` part held as
/// a file, and answered as a `Message` of the chat; an ephemeral one is held apart; one with not
/// exactly one of `html`, `markdown` and `blocks` is refused, and a draft takes no zero id.
#[test]
fn a_rich_message_is_held_and_answered_and_a_draft_takes_no_zero_id() {
    let fake = FakeTelegram::start();
    let chat = GROUP.to_string();
    let rich = json!({"html": "<p>Se <img id=\"a\"></p>", "is_rtl": true,
                      "media": [{"id": "a",
                                 "media": {"type": "photo", "media": "attach://file0"}}]});
    let (content_type, body) = multipart(&[
        Part::Field("chat_id", &chat),
        Part::Field("rich_message", &rich.to_string()),
        Part::File("file0", b"photo"),
    ]);
    let (status, sent) = post(&fake, "sendRichMessage", &content_type, &body);
    assert_eq!(status, 200, "{sent}");
    let message = &sent["result"];
    let id = message["message_id"].as_i64().unwrap();
    assert_eq!(message["chat"]["id"], GROUP);
    assert_eq!(message["rich_message"]["blocks"][0]["type"], "paragraph");
    assert_eq!(message["rich_message"]["is_rtl"], true);
    assert_eq!(fake.message(GROUP, id).as_ref(), Some(message));
    assert_eq!(fake.rich_input(GROUP, id), Some(rich));
    assert_eq!(fake.rich_input(GROUP, id + 1), None);

    // By blocks, with a keyboard and the message it replies to.
    fake.deliver(said(4711, None));
    let blocks = json!([{"type": "divider"}]);
    let (status, sent) = call(
        &fake,
        "sendRichMessage",
        json!({"chat_id": GROUP, "rich_message": {"blocks": blocks},
               "reply_parameters": {"message_id": 4711},
               "reply_markup": {"inline_keyboard": [[{"text": "Ok", "callback_data": "ok"}]]}}),
    );
    assert_eq!(status, 200, "{sent}");
    let with_keyboard = sent["result"]["message_id"].as_i64().unwrap();
    assert_eq!(sent["result"]["reply_to_message"]["message_id"], 4711);
    assert_eq!(
        sent["result"]["reply_markup"]["inline_keyboard"][0][0]["callback_data"],
        "ok"
    );
    assert_eq!(
        fake.rich_input(GROUP, with_keyboard),
        Some(json!({"blocks": blocks}))
    );

    // An ephemeral reply to a callback query names its chat through the query.
    let query = fake.press(GROUP, with_keyboard, PRIVATE, "ok");
    let (status, sent) = call(
        &fake,
        "sendRichMessage",
        json!({"rich_message": {"markdown": "only *Anna*"},
               "ephemeral_message_parameters": {"callback_query_id": query}}),
    );
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["result"]["message_id"], 0);
    assert_eq!(sent["result"]["receiver_user"]["id"], PRIVATE);
    let eid = sent["result"]["ephemeral_message_id"].as_i64().unwrap();
    assert_eq!(
        fake.ephemeral(GROUP, PRIVATE, eid).as_ref(),
        Some(&sent["result"])
    );
    assert_eq!(
        fake.ephemeral_rich_input(GROUP, PRIVATE, eid),
        Some(json!({"markdown": "only *Anna*"}))
    );
    assert_eq!(fake.rich_input(GROUP, 0), None);
    assert!(fake.message(GROUP, 0).is_none());

    // No chat and no query to take it from is invalid; a query the fake never issued is one
    // Telegram refuses.
    let (status, _) = call(
        &fake,
        "sendRichMessage",
        json!({"rich_message": {"html": "x"}}),
    );
    assert_eq!(status, 400);
    assert_eq!(fake.invalid_requests().len(), 1);
    let unknown = json!({"callback_query_id": "nothing"});
    assert_eq!(
        refusal(call(
            &fake,
            "sendRichMessage",
            json!({"rich_message": {"html": "x"}, "ephemeral_message_parameters": unknown}),
        )),
        TOO_OLD
    );

    // Exactly one of the three: none and two or more are refused as Telegram refuses them, so
    // they are no more invalid requests.
    for rich in [
        json!({}),
        json!({"is_rtl": true}),
        json!({"html": "x", "markdown": "x"}),
        json!({"html": "x", "markdown": "x", "blocks": blocks}),
    ] {
        let body = json!({"chat_id": GROUP, "rich_message": rich});
        assert_eq!(refusal(call(&fake, "sendRichMessage", body)), RICH_INVALID);
    }
    assert_eq!(fake.invalid_requests().len(), 1);

    // The draft is held as the parameters came; a draft of 0 is refused.
    let draft = json!({"chat_id": GROUP, "draft_id": 7, "rich_message": {"markdown": "par"},
                       "can_stop": true, "keep_on_stop": true});
    let (status, sent) = call(&fake, "sendRichMessageDraft", draft.clone());
    assert_eq!((status, &sent["result"]), (200, &json!(true)), "{sent}");
    assert_eq!(fake.draft(GROUP, 7), Some(draft));
    assert_eq!(
        refusal(call(
            &fake,
            "sendRichMessageDraft",
            json!({"chat_id": GROUP, "draft_id": 0, "rich_message": {"markdown": "par"}}),
        )),
        "Bad Request: draft_id must be non-zero"
    );
    assert_eq!(fake.draft(GROUP, 0), None);
    assert_eq!(fake.invalid_requests().len(), 1);
}

/// Passport errors are held per user the bot has met, the last call replacing the ones before;
/// an error with no `source`, `type` or `message`, or without its kind's hash fields, is invalid.
#[test]
fn passport_errors_are_held_per_user_and_a_malformed_one_is_recorded() {
    let fake = FakeTelegram::start();
    let errors = json!([
        {"source": "data", "type": "passport", "field_name": "birth_date",
         "data_hash": "Zm9v", "message": "The date looks wrong"},
        {"source": "front_side", "type": "driver_license", "file_hash": "YmFy",
         "message": "The scan is blurry"},
        {"source": "files", "type": "utility_bill", "file_hashes": ["YQ==", "Yg=="],
         "message": "A page is missing"},
        {"source": "unspecified", "type": "address", "element_hash": "YmF6",
         "message": "Check it again"},
    ]);
    assert!(fake.passport_errors(PRIVATE).is_empty());
    let (status, sent) = call(
        &fake,
        "setPassportDataErrors",
        json!({"user_id": PRIVATE, "errors": errors}),
    );
    assert_eq!((status, &sent["result"]), (200, &json!(true)), "{sent}");
    assert_eq!(
        fake.passport_errors(PRIVATE),
        errors.as_array().unwrap().clone()
    );
    assert!(fake.passport_errors(GROUP).is_empty());

    // A later call replaces them, and an empty list clears them.
    let one = json!([{"source": "selfie", "type": "passport", "file_hash": "cXV4",
                      "message": "No face"}]);
    let set = |errors: &Value| {
        call(
            &fake,
            "setPassportDataErrors",
            json!({"user_id": PRIVATE, "errors": errors}),
        )
    };
    assert_eq!(set(&one).0, 200);
    assert_eq!(
        fake.passport_errors(PRIVATE),
        one.as_array().unwrap().clone()
    );
    assert_eq!(set(&json!([])).0, 200);
    assert!(fake.passport_errors(PRIVATE).is_empty());
    assert_eq!(set(&one).0, 200);
    assert!(fake.invalid_requests().is_empty());

    // A user the bot has not met is refused as Telegram refuses it.
    assert_eq!(
        refusal(call(
            &fake,
            "setPassportDataErrors",
            json!({"user_id": 5, "errors": one})
        )),
        "Bad Request: user not found"
    );
    // Each malformed error is recorded, and changes nothing held.
    let bad = [
        (
            json!({"type": "passport", "file_hash": "x", "message": "m"}),
            "has no source",
        ),
        (
            json!({"source": "selfie", "file_hash": "x", "message": "m"}),
            "of source `selfie` has no `type`",
        ),
        (
            json!({"source": "selfie", "type": "passport", "file_hash": "x"}),
            "of source `selfie` has no `message`",
        ),
        (
            json!({"source": "data", "type": "passport", "field_name": "a", "message": "m"}),
            "of source `data` has no `data_hash`",
        ),
        (
            json!({"source": "files", "type": "utility_bill", "file_hashes": [], "message": "m"}),
            "of source `files` has no `file_hashes`",
        ),
        (
            json!({"source": "unspecified", "type": "address", "message": "m"}),
            "of source `unspecified` has no `element_hash`",
        ),
        (
            json!({"source": "face", "type": "passport", "message": "m"}),
            "has the source `face`, which is none of Telegram's",
        ),
    ];
    for (n, (error, why)) in bad.iter().enumerate() {
        let errors = json!([one[0].clone(), error]);
        assert_eq!(
            refusal(set(&errors)),
            format!("Bad Request: errors[1] {why}")
        );
        assert_eq!(fake.invalid_requests().len(), n + 1);
    }
    assert_eq!(
        fake.passport_errors(PRIVATE),
        one.as_array().unwrap().clone()
    );
}

/// The rows of a `getGameHighScores` answer: position, user and score.
fn rows(answer: &(u16, Value)) -> Vec<(i64, i64, i64)> {
    assert_eq!(answer.0, 200, "{}", answer.1);
    answer.1["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["position"].as_i64().unwrap(),
                row["user"]["id"].as_i64().unwrap(),
                row["score"].as_i64().unwrap(),
            )
        })
        .collect()
}

/// A game is sent only when seeded and with a keyboard that launches it; its score is set, beaten
/// only with `force`, kept per message and per inline message, and read back as the user, two
/// neighbours on each side and the top three.
#[test]
fn a_game_is_sent_scored_beaten_only_with_force_and_read_back_with_its_neighbours() {
    let fake = FakeTelegram::start();
    let unseeded = json!({"chat_id": GROUP, "game_short_name": "lumberjack"});
    assert_eq!(
        refusal(call(&fake, "sendGame", unseeded)),
        "Bad Request: GAME_SHORT_NAME_INVALID"
    );
    fake.seed_game("lumberjack");
    let launch = json!({"inline_keyboard": [[{"text": "Play", "callback_game": {}},
                                              {"text": "Rules", "url": "https://example.com"}]]});
    let (status, sent) = call(
        &fake,
        "sendGame",
        json!({"chat_id": GROUP, "game_short_name": "lumberjack", "reply_markup": launch}),
    );
    assert_eq!(status, 200, "{sent}");
    let id = sent["result"]["message_id"].as_i64().unwrap();
    assert_eq!(sent["result"]["game"]["title"], "Lumberjack");
    assert_eq!(sent["result"]["reply_markup"], launch);
    assert_eq!(fake.message(GROUP, id).as_ref(), Some(&sent["result"]));
    let plain = json!({"inline_keyboard": [[{"text": "Rules", "url": "https://example.com"}]]});
    assert_eq!(
        refusal(call(
            &fake,
            "sendGame",
            json!({"chat_id": GROUP, "game_short_name": "lumberjack", "reply_markup": plain}),
        )),
        "Bad Request: BUTTON_TYPE_INVALID"
    );
    assert!(fake.invalid_requests().is_empty());

    // Scored: the held message is answered with the scoreboard in its text.
    let game = GameMessage::Held(GROUP, id);
    let score = |score: i64, extra: Value| {
        let mut body = json!({"user_id": PRIVATE, "score": score, "chat_id": GROUP,
                              "message_id": id});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        call(&fake, "setGameScore", body)
    };
    let (status, set) = score(50, json!({}));
    assert_eq!(status, 200, "{set}");
    assert_eq!(set["result"]["game"]["text"], "1. Anna - 50");
    assert_eq!(set["result"]["message_id"], id);
    assert_eq!(fake.message(GROUP, id).as_ref(), Some(&set["result"]));
    assert_eq!(fake.game_scores(&game), [(PRIVATE, 50)]);

    // Not greater than the current score is refused unless forced; the flag keeps the text.
    for same_or_less in [50, 40] {
        assert_eq!(
            refusal(score(same_or_less, json!({}))),
            "Bad Request: BOT_SCORE_NOT_MODIFIED"
        );
    }
    assert_eq!(fake.game_scores(&game), [(PRIVATE, 50)]);
    let (status, forced) = score(40, json!({"force": true}));
    assert_eq!(status, 200, "{forced}");
    assert_eq!(fake.game_scores(&game), [(PRIVATE, 40)]);
    let (status, quiet) = score(60, json!({"disable_edit_message": true}));
    assert_eq!(status, 200, "{quiet}");
    assert_eq!(quiet["result"]["game"]["text"], "1. Anna - 40");
    assert_eq!(fake.game_scores(&game), [(PRIVATE, 60)]);
    // A negative score is one the plugin must never send.
    assert_eq!(
        refusal(score(-1, json!({}))),
        "Bad Request: score is negative"
    );
    assert_eq!(fake.invalid_requests().len(), 1);

    // An inline message is answered `true`, and keeps its own scores.
    let inline = GameMessage::Inline("inl-1".into());
    let (status, set) = call(
        &fake,
        "setGameScore",
        json!({"user_id": PRIVATE, "score": 10, "inline_message_id": "inl-1"}),
    );
    assert_eq!((status, &set["result"]), (200, &json!(true)), "{set}");
    assert_eq!(fake.game_scores(&inline), [(PRIVATE, 10)]);
    assert_eq!(fake.game_scores(&game), [(PRIVATE, 60)]);
    // A message named neither way is invalid; one that is no game of the bot's is refused.
    let (status, _) = call(
        &fake,
        "setGameScore",
        json!({"user_id": PRIVATE, "score": 1}),
    );
    assert_eq!(status, 400);
    assert_eq!(fake.invalid_requests().len(), 2);
    fake.deliver(said(4711, None));
    assert_eq!(
        refusal(call(
            &fake,
            "setGameScore",
            json!({"user_id": PRIVATE, "score": 1, "chat_id": GROUP, "message_id": 4711}),
        )),
        "Bad Request: message can't be edited"
    );

    // Eight other players, best first: user 1001 has 800, down to 1008 with 100.
    fake.seed_game_score(&game, PRIVATE, 5);
    for (n, user) in (1001..=1008).enumerate() {
        fake.seed_game_score(&game, user, 800 - 100 * n as i64);
    }
    let ranked = fake.game_scores(&game);
    assert_eq!(ranked.len(), 9);
    assert_eq!(ranked[0], (1001, 800));
    assert_eq!(ranked[8], (PRIVATE, 5));
    let read = |user: i64| {
        rows(&call(
            &fake,
            "getGameHighScores",
            json!({"user_id": user, "chat_id": GROUP, "message_id": id}),
        ))
    };
    // The middle one: two on each side, and the top three.
    assert_eq!(
        read(1005),
        [
            (1, 1001, 800),
            (2, 1002, 700),
            (3, 1003, 600),
            (4, 1004, 500),
            (5, 1005, 400),
            (6, 1006, 300),
            (7, 1007, 200)
        ]
    );
    // The last but one: its neighbours, and the top three apart from them.
    assert_eq!(
        read(1008),
        [
            (1, 1001, 800),
            (2, 1002, 700),
            (3, 1003, 600),
            (6, 1006, 300),
            (7, 1007, 200),
            (8, 1008, 100),
            (9, PRIVATE, 5)
        ]
    );
    // The first: itself and its neighbours below, which the top three cover.
    assert_eq!(read(1001), [(1, 1001, 800), (2, 1002, 700), (3, 1003, 600)]);
    // A user with no score in the table has no neighbours: the top three.
    fake.seed_game_score(&inline, 2000, 3);
    assert_eq!(read(2000).len(), 3);
    // The inline message's own table.
    let inline_rows = rows(&call(
        &fake,
        "getGameHighScores",
        json!({"user_id": PRIVATE, "inline_message_id": "inl-1"}),
    ));
    assert_eq!(inline_rows, [(1, PRIVATE, 10), (2, 2000, 3)]);
    // A message named neither way is invalid.
    let (status, _) = call(&fake, "getGameHighScores", json!({"user_id": PRIVATE}));
    assert_eq!(status, 400);
    assert_eq!(fake.invalid_requests().len(), 3);
}
