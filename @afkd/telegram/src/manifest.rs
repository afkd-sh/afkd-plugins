//! Holds `afkd-plugin.toml` to the vocabulary this crate reads, so the manifest afkd
//! types a config against and the code that answers it cannot drift apart.
//!
//! The manifest is data afkd reads without running anything, which is why it is a TOML
//! file and not generated from these constants — and why this test exists. The crate has
//! no TOML dependency, so the scan below reads exactly the shape the manifest is written
//! in: `[[table]]` headers, and `key = value` lines, each value kept as written, bar `doc`:
//! the line of prose on an item is for the editor, and `checks/` holds it to its rule.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::action::DOWNLOAD_FILE;
use crate::settings::{Declared, SETTINGS};
use crate::shape::method_names;
use crate::trigger::MESSAGE_KIND;

/// The name every slot passes the update under.
const SLOT: &str = "update";

/// The handle type's name: Telegram's `Update`.
const UPDATE: &str = "Update";

/// The struct every action takes first, as the parameter `bot`.
const BOT: &str = "Bot";

pub(crate) const MANIFEST: &str = include_str!("../afkd-plugin.toml");

/// One table of the manifest: its header (`""` for the top level) and its keys, each
/// with its value as written (`"message"`, `true`, `"list[str]"`).
type Table = (String, BTreeMap<String, String>);

/// A table and the tables written under it: a `[[kind.slot]]` and its `[[kind.slot.param]]`s.
type Group = (BTreeMap<String, String>, Vec<BTreeMap<String, String>>);

/// Scan the manifest into its tables, in order.
pub(crate) fn tables(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![(String::new(), BTreeMap::new())];
    for line in text
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
    {
        if let Some(header) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            tables.push((header.to_string(), BTreeMap::new()));
        } else if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "doc" {
                continue;
            }
            let table = &mut tables.last_mut().unwrap().1;
            table.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    tables
}

/// The tables under `header`, in order.
fn named<'a>(tables: &'a [Table], header: &str) -> Vec<&'a BTreeMap<String, String>> {
    tables
        .iter()
        .filter(|(h, _)| h == header)
        .map(|(_, table)| table)
        .collect()
}

/// Each `parent` table with the `child` tables written under it, in order. A `parent`
/// table ends at the next table that is neither it nor its `child`.
pub(crate) fn grouped(tables: &[Table], parent: &str, child: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut open = false;
    for (header, t) in tables {
        if header == parent {
            groups.push((t.clone(), Vec::new()));
            open = true;
        } else if header == child && open {
            groups.last_mut().unwrap().1.push(t.clone());
        } else {
            open = false;
        }
    }
    groups
}

/// A table as written from `pairs`, each value already spelled as TOML.
fn table(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `s` as a TOML basic string.
fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

/// The tables `declared` spells, each its name, its type and its other keys.
fn declared(declared: &[Declared]) -> Vec<BTreeMap<String, String>> {
    declared
        .iter()
        .map(|(name, ty, extra)| {
            let mut t = table(extra);
            t.insert("name".into(), quoted(name));
            t.insert("type".into(), quoted(ty));
            t
        })
        .collect()
}

/// The manifest's top level carries the plugin's fixed fields, at protocol 2.
#[test]
fn the_manifest_names_the_plugin_and_its_finished_binary() {
    let tables = tables(MANIFEST);
    let top = &tables[0].1;
    for (key, value) in [
        ("name", "@afkd/telegram"),
        ("shape", "provider"),
        ("source", "https://github.com/afkd-sh/afkd-plugins"),
        ("exec", env!("CARGO_PKG_NAME")),
        ("version", env!("CARGO_PKG_VERSION")),
    ] {
        assert_eq!(top[key], quoted(value), "{key}");
    }
    assert_eq!(top["proto"], crate::wire::PROTO.to_string());
    assert!(!top.contains_key("build"), "{top:?}");
    for obsolete in ["trigger", "trigger.block", "worker", "command", "kind.hook"] {
        assert!(named(&tables, obsolete).is_empty(), "{obsolete}");
    }
}

/// The plugin declares no settings of its own: a call is made as the `telegram.Bot` it is
/// passed, so a config that imports the plugin needs no settings file.
#[test]
fn no_config_setting_is_declared() {
    let tables = tables(MANIFEST);
    assert!(named(&tables, "config.setting").is_empty());
    assert!(named(&tables, "config").is_empty());
}

/// The embedded schema `shape` reads, which the generator writes beside the manifest.
const SCHEMA: &str = include_str!("bot_api.json");

/// The structs of the manifest, each name with its fields as `(name, type)` in order.
fn structs(tables: &[Table]) -> BTreeMap<String, Vec<(String, String)>> {
    grouped(tables, "struct", "struct.field")
        .into_iter()
        .map(|(s, fields)| {
            (
                s["name"].trim_matches('"').to_string(),
                fields
                    .iter()
                    .map(|f| {
                        (
                            f["name"].trim_matches('"').to_string(),
                            f["type"].trim_matches('"').to_string(),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

/// The enums of the manifest, each name with its members.
fn enums(tables: &[Table]) -> BTreeMap<String, Vec<String>> {
    named(tables, "enum")
        .into_iter()
        .map(|e| {
            let values = e["values"]
                .trim_matches(|c| c == '[' || c == ']')
                .split(", ")
                .map(|v| v.trim_matches('"').to_string())
                .collect();
            (e["name"].trim_matches('"').to_string(), values)
        })
        .collect()
}

/// The one handle is Telegram's `Update`, its fields the schema's, each with its type, and
/// every one of them documented for the editor.
#[test]
fn the_handle_is_the_update_with_the_schemas_fields() {
    let tables = tables(MANIFEST);
    let handles = grouped(&tables, "handle", "handle.field");
    assert_eq!(handles.len(), 1, "one handle, the update");
    let (handle, fields) = &handles[0];
    assert_eq!(handle["name"], quoted(UPDATE));
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let want: Vec<(String, String)> = schema["handle"]["Update"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().to_string(),
                f["type"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let got: Vec<(String, String)> = fields
        .iter()
        .map(|f| {
            (
                f["name"].trim_matches('"').to_string(),
                f["type"].trim_matches('"').to_string(),
            )
        })
        .collect();
    assert_eq!(got, want);
    assert_eq!(
        got[0],
        ("update_id".into(), "int".into()),
        "the id is Telegram's"
    );
    assert!(got.contains(&("message".into(), "Message?".into())));
    // The schema's structs are the manifest's, field for field, but `Bot`, which Telegram
    // never sends.
    let mut manifest = structs(&tables);
    assert!(manifest.remove("Bot").is_some());
    let schema_structs = schema["structs"].as_object().unwrap();
    assert_eq!(schema_structs.len(), manifest.len());
    for (name, fields) in &manifest {
        let of_schema: Vec<(String, String)> = schema_structs[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["name"].as_str().unwrap().to_string(),
                    f["type"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(&of_schema, fields, "{name}");
    }
    // And its enums' members, the words after them.
    let enums = enums(&tables);
    let schema_enums = schema["enums"].as_object().unwrap();
    assert_eq!(schema_enums.len(), enums.len());
    for (name, members) in &enums {
        let mut of_schema: Vec<&str> = schema_enums[name]["words"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w[0].as_str().unwrap())
            .collect();
        // An enum Telegram sends has `Unknown` after Telegram's own words.
        if schema_enums[name]["unknown"].as_bool().unwrap() && !of_schema.contains(&"Unknown") {
            of_schema.push("Unknown");
        }
        assert_eq!(of_schema, *members, "{name}");
    }
}

/// What the Bot API's types come to, held to the rules the README writes out: the field that
/// is a plain `InputFile` is a path, a type with no fields is no struct, a message holds the
/// message it replies to, `parse_mode` is an enum of Telegram's words, and `Bot` is the bot.
#[test]
fn the_bot_api_types_follow_the_mapping_rules() {
    let tables = tables(MANIFEST);
    let structs = structs(&tables);
    let enums = enums(&tables);
    let field = |s: &str, f: &str| -> String {
        structs[s]
            .iter()
            .find(|(name, _)| name == f)
            .unwrap_or_else(|| panic!("`{s}` has no field `{f}`"))
            .1
            .clone()
    };
    // A plain InputFile is a path, an `InputFile or String` and a String are one too.
    assert_eq!(field("InputMediaVideo", "thumbnail"), "str?");
    assert_eq!(field("InputMediaPhoto", "media"), "str");
    assert_eq!(field("InputSticker", "sticker"), "str");
    assert!(!structs.contains_key("InputFile"), "InputFile is no struct");
    assert!(!enums.contains_key("InputFile"));
    // A type with no fields is no struct, and a field of it is `bool?`.
    for fieldless in [
        "ForumTopicClosed",
        "VideoChatStarted",
        "CallbackGame",
        "DisabledButton",
    ] {
        assert!(!structs.contains_key(fieldless), "{fieldless}");
    }
    assert_eq!(field("Message", "forum_topic_closed"), "bool?");
    assert_eq!(field("InlineKeyboardButton", "callback_game"), "bool?");
    // A struct holds itself behind a `?`, and its fields are Telegram's own.
    assert_eq!(field("Message", "reply_to_message"), "Message?");
    assert_eq!(field("Message", "chat"), "Chat");
    assert_eq!(field("Message", "from"), "User?");
    assert_eq!(field("Message", "photo"), "list[PhotoSize]?");
    assert_eq!(field("Message", "message_id"), "int");
    assert_eq!(field("ReplyParameters", "chat_id"), "str?");
    assert_eq!(
        field("ReplyKeyboardMarkup", "keyboard"),
        "list[list[KeyboardButton]]"
    );
    // Fixed words are enums in Ada_Case, and one that Telegram sends has an `Unknown`.
    assert_eq!(
        enums["ParseMode"],
        ["Markdown_V2", "Html", "Markdown"],
        "Telegram's MarkdownV2, HTML and Markdown"
    );
    assert_eq!(field("InputMediaPhoto", "parse_mode"), "ParseMode?");
    assert_eq!(field("Chat", "type"), "ChatType");
    assert_eq!(
        enums["ChatType"],
        ["Private", "Group", "Supergroup", "Channel", "Unknown"]
    );
    assert!(enums["MessageEntityType"].contains(&"Text_Link".to_string()));
    assert!(enums["UpdateType"].contains(&"Edited_Message".to_string()));
    // Kinds are one struct and each their own, told apart by an enum.
    assert_eq!(field("ChatMember", "status"), "ChatMemberStatus");
    assert_eq!(field("ChatMemberOwner", "status"), "ChatMemberStatus");
    assert_eq!(field("ChatBoostSource", "source"), "ChatBoostSourceSource");
    assert_eq!(field("OwnedGift", "gift"), "OwnedGiftGift");
    assert_eq!(field("OwnedGiftRegular", "gift"), "Gift");
    assert_eq!(field("MaybeInaccessibleMessage", "text"), "str?");
    assert!(
        !structs["MaybeInaccessibleMessage"]
            .iter()
            .any(|(f, _)| f == "type"),
        "where Telegram has no such field, none is added"
    );
    assert!(structs.contains_key("ReplyMarkup"));
    // `Bot` is the bot a call speaks as.
    assert_eq!(
        structs["Bot"],
        [
            ("token".to_string(), "str".to_string()),
            ("base_url".to_string(), "str".to_string())
        ]
    );
    let bot = grouped(&tables, "struct", "struct.field")
        .into_iter()
        .find(|(s, _)| s["name"] == quoted("Bot"))
        .unwrap()
        .1;
    assert_eq!(bot[0].get("secret").map(String::as_str), Some("true"));
    assert_eq!(bot[1]["default"], quoted("https://api.telegram.org"));
    // A struct's every field type is a scalar, an enum or a struct the manifest declares.
    for (name, fields) in &structs {
        for (f, ty) in fields {
            let mut base = ty.trim_end_matches('?');
            while let Some(inner) = base.strip_prefix("list[").and_then(|b| b.strip_suffix(']')) {
                base = inner.trim_end_matches('?');
            }
            assert!(
                ["int", "float", "bool", "str"].contains(&base)
                    || structs.contains_key(base)
                    || enums.contains_key(base),
                "{name}.{f} is typed `{ty}`"
            );
        }
    }
}

/// The one `[[kind]]` is the main trigger, claiming one update per run, and declares the
/// settings the code reads, key for key and in order — never afkd's own claim keys — and
/// the four slots afkd runs, each passed the bot beside the run and the update.
#[test]
fn the_kind_is_the_main_claiming_trigger_with_every_setting_typed() {
    let tables = tables(MANIFEST);
    assert_eq!(
        named(&tables, "kind"),
        [&table(&[
            ("name", &quoted(MESSAGE_KIND)),
            ("role", "\"trigger\""),
            ("main", "true"),
            ("claims", "true"),
        ])]
    );
    let settings: Vec<BTreeMap<String, String>> = named(&tables, "kind.setting")
        .into_iter()
        .cloned()
        .collect();
    assert_eq!(settings, declared(SETTINGS));
    for afkds in ["every", "max_attempts"] {
        assert!(
            settings.iter().all(|s| s["name"] != quoted(afkds)),
            "`{afkds}` is afkd's to declare"
        );
    }
    let param = |name: &str, ty: &str| table(&[("name", &quoted(name)), ("type", &quoted(ty))]);
    let slot = |name: &str, when: Option<&str>| {
        let mut t = table(&[("name", &quoted(name))]);
        let mut params = Vec::new();
        if when != Some("pre") {
            params.push(param("run", "afkd.Run"));
        }
        params.push(param("bot", BOT));
        params.push(param(SLOT, UPDATE));
        if let Some(when) = when {
            t.insert("when".into(), quoted(when));
            if when == "post" {
                params.push(param("outcome", "afkd.Outcome"));
            }
        }
        (t, params)
    };
    assert_eq!(
        grouped(&tables, "kind.slot", "kind.slot.param"),
        [
            slot("on_run", None),
            slot("on_claim", Some("pre")),
            slot("on_done", Some("post")),
            slot("on_fail", Some("post")),
        ],
        "no on_park: nothing parks an update"
    );
}

/// The `[[action]]`s are exactly the methods of the schema the code decodes calls by, in
/// lower_snake, and `download_file`, each taking a `bot: Bot` first: the schema's parameters
/// after it, named-only, and what it returns.
#[test]
fn the_actions_are_the_schemas_methods_and_download_file_each_taking_a_bot_first() {
    let tables = tables(MANIFEST);
    let actions = grouped(&tables, "action", "action.param");
    let mut got: Vec<&str> = actions
        .iter()
        .map(|(a, _)| a["name"].trim_matches('"'))
        .collect();
    got.sort_unstable();
    let mut want = method_names().unwrap();
    want.push(DOWNLOAD_FILE);
    want.sort_unstable();
    assert_eq!(got, want);
    assert!(want.len() > 17, "the schema's methods and download_file");

    let bot = table(&[
        ("name", "\"bot\""),
        ("type", &quoted(BOT)),
        ("required", "true"),
    ]);
    for (action, params) in &actions {
        let name = action["name"].trim_matches('"');
        let mut first = params[0].clone();
        first.remove("doc");
        assert_eq!(first, bot, "{name} takes the bot first");
    }

    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let methods = schema["methods"].as_object().unwrap();
    for (action, params) in &actions {
        let name = action["name"].trim_matches('"');
        let Some(method) = methods.get(name) else {
            continue;
        };
        assert_eq!(
            action.get("returns").map(|r| r.trim_matches('"')),
            method["returns"].as_str(),
            "{name} returns"
        );
        let have: Vec<(&str, &str, bool, bool)> = params[1..]
            .iter()
            .map(|p| {
                (
                    p["name"].trim_matches('"'),
                    p["type"].trim_matches('"'),
                    p.get("required").map(String::as_str) == Some("true"),
                    p.get("named_only").map(String::as_str) == Some("true"),
                )
            })
            .collect();
        let want: Vec<(&str, &str)> = method["params"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap(), p["type"].as_str().unwrap()))
            .collect();
        assert_eq!(
            have.iter().map(|(n, t, _, _)| (*n, *t)).collect::<Vec<_>>(),
            want,
            "{name}'s parameters"
        );
        assert!(have.iter().all(|(_, _, _, named)| *named), "{name}");
    }

    // The one hand-written action takes its two strings after the bot, in order.
    let download = actions
        .iter()
        .find(|(a, _)| a["name"] == quoted(DOWNLOAD_FILE))
        .unwrap();
    assert!(!download.0.contains_key("returns"), "it gives nothing");
    let required = |name: &str| {
        table(&[
            ("name", &quoted(name)),
            ("type", "\"str\""),
            ("required", "true"),
        ])
    };
    let rest: Vec<BTreeMap<String, String>> = download.1[1..]
        .iter()
        .map(|p| {
            let mut p = p.clone();
            p.remove("doc");
            p
        })
        .collect();
    assert_eq!(rest, [required("file_path"), required("to")]);
    assert!(
        named(&tables, "value").is_empty(),
        "a plugin exposes no values"
    );
}

/// A plugin's kinds, actions, withables, handle types, structs and enums share one namespace,
/// and afkd's install refuses a collision; so no name is declared twice across them.
#[test]
fn no_kind_action_handle_struct_or_enum_shares_a_name() {
    let tables = tables(MANIFEST);
    let mut names: Vec<&str> = ["handle", "kind", "action", "struct", "enum"]
        .iter()
        .flat_map(|header| named(&tables, header))
        .map(|t| t["name"].as_str())
        .collect();
    let all = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), all, "{names:?}");
}
