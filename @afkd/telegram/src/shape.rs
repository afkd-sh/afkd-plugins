//! Telegram's JSON as the value afkd checks: [`shape`] turns an object the Bot API sent into
//! the value of the manifest's type of it.
//!
//! afkd holds a struct, a handle's fields and a returned value to the manifest: every
//! declared field of a struct is present, of its declared type, and no other is. Telegram's
//! JSON is none of that, since it leaves out what it has not got and adds fields with every
//! Bot API version. So [`shape`] reads `bot_api.json`, which `tools/@afkd/telegram/
//! gen-bot-api.py` writes beside the manifest from the same Bot API page, and for each struct
//! it meets:
//!
//! - every declared field is present, `null` where Telegram left it out and the field is
//!   optional, and a field newer than the Bot API version the manifest follows is dropped;
//! - an `int`, or an `Integer or String` such as a `chat_id`, is a string where the type is
//!   `str`;
//! - an object with no fields, `{}`, is `true` where the type is `bool`: a type Telegram gives
//!   no fields is no struct, and its field is `bool?`;
//! - an enum's word is its member, and a word the manifest does not know is `Unknown` where
//!   the enum has one;
//! - a type Telegram also sends as a plain string or an array of itself (`RichText`) is read,
//!   when it is neither an object, as the struct with every field `null` and its required
//!   enum `Unknown`;
//! - a required field Telegram left out is an error naming its path, `message.chat.id`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{Map, Number, Value};

/// The schema the generator wrote beside the manifest.
const SCHEMA: &str = include_str!("bot_api.json");

/// A type as the manifest writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    Int,
    Float,
    Bool,
    Str,
    /// One of the schema's structs, or its handle.
    Struct(String),
    /// One of the schema's enums.
    Enum(String),
    List(Box<Ty>),
}

/// One field of a struct: its name, its type and whether it is optional (`T?`).
#[derive(Debug)]
struct Field {
    name: String,
    ty: Ty,
    optional: bool,
}

/// An enum's words: each member with the word Telegram writes it as, and whether a word that
/// is none of them reads as `Unknown`.
#[derive(Debug)]
struct EnumDef {
    words: Vec<(String, String)>,
    unknown: bool,
}

#[derive(Debug)]
struct Schema {
    structs: HashMap<String, Vec<Field>>,
    enums: HashMap<String, EnumDef>,
    plain: HashSet<String>,
}

/// The manifest's type text, `list[Message]?`, as a type and whether it is optional.
fn parse_ty(text: &str, schema: &Schema) -> Result<(Ty, bool), String> {
    let (text, optional) = match text.strip_suffix('?') {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let ty = match text {
        "int" => Ty::Int,
        "float" => Ty::Float,
        "bool" => Ty::Bool,
        "str" => Ty::Str,
        _ => match text
            .strip_prefix("list[")
            .and_then(|rest| rest.strip_suffix(']'))
        {
            Some(inner) => Ty::List(Box::new(parse_ty(inner, schema)?.0)),
            None if schema.enums.contains_key(text) => Ty::Enum(text.to_string()),
            None => Ty::Struct(text.to_string()),
        },
    };
    Ok((ty, optional))
}

fn schema() -> Result<&'static Schema, String> {
    static CELL: OnceLock<Result<Schema, String>> = OnceLock::new();
    CELL.get_or_init(|| read_schema(SCHEMA).map_err(|e| format!("bot_api.json: {e}")))
        .as_ref()
        .map_err(Clone::clone)
}

fn read_schema(text: &str) -> Result<Schema, String> {
    let json: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let object = |key: &str| {
        json.get(key)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("no `{key}`"))
    };
    let mut schema = Schema {
        structs: HashMap::new(),
        enums: HashMap::new(),
        plain: json
            .get("plain")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
    };
    for (name, def) in object("enums")? {
        let words = def["words"]
            .as_array()
            .ok_or("an enum with no words")?
            .iter()
            .map(|w| {
                (
                    w[0].as_str().unwrap_or("").into(),
                    w[1].as_str().unwrap_or("").into(),
                )
            })
            .collect();
        schema.enums.insert(
            name.clone(),
            EnumDef {
                words,
                unknown: def["unknown"].as_bool().unwrap_or(false),
            },
        );
    }
    // The handle's fields are shaped as a struct's.
    let mut raw: Vec<(&String, &Value)> = object("structs")?.iter().collect();
    raw.extend(object("handle")?.iter());
    for (name, fields) in raw {
        let mut out = Vec::new();
        for field in fields.as_array().ok_or("a struct with no fields")? {
            let (ty, optional) = parse_ty(field["type"].as_str().unwrap_or(""), &schema)?;
            out.push(Field {
                name: field["name"].as_str().unwrap_or("").to_string(),
                ty,
                optional,
            });
        }
        schema.structs.insert(name.clone(), out);
    }
    Ok(schema)
}

/// `raw`, an object Telegram sent, as the value of the manifest's type `ty` (a struct's or the
/// handle's name, `Update`, `Message`), or the sentence naming the path that does not read.
pub(crate) fn shape(ty: &str, raw: &Value) -> Result<Value, String> {
    let schema = schema()?;
    if !schema.structs.contains_key(ty) {
        return Err(format!("`{ty}` is no type of the Bot API"));
    }
    let mut path = Vec::new();
    value(schema, &Ty::Struct(ty.to_string()), raw, &mut path)
}

/// Where in the object a problem is: `message.chat.id`, `message.photo[1].width`.
fn at(path: &[String]) -> String {
    let mut out = String::new();
    for part in path {
        if !part.starts_with('[') && !out.is_empty() {
            out.push('.');
        }
        out.push_str(part);
    }
    out
}

fn value(schema: &Schema, ty: &Ty, raw: &Value, path: &mut Vec<String>) -> Result<Value, String> {
    let wrong = |path: &[String], what: &str| Err(format!("{} is not {what}", at(path)));
    match ty {
        Ty::Int => match raw {
            Value::Number(n) if n.is_i64() || n.is_u64() => Ok(raw.clone()),
            Value::Number(n) => match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f.abs() < 9e15 => Ok(Value::from(f as i64)),
                _ => wrong(path, "an int"),
            },
            _ => wrong(path, "an int"),
        },
        Ty::Float => match raw.as_f64() {
            Some(f) => Ok(Number::from_f64(f).map_or(Value::Null, Value::Number)),
            None => wrong(path, "a float"),
        },
        // `{}` is how Telegram sends what it gives no fields.
        Ty::Bool => match raw {
            Value::Bool(_) => Ok(raw.clone()),
            Value::Object(_) => Ok(Value::Bool(true)),
            _ => wrong(path, "a bool"),
        },
        Ty::Str => match raw {
            Value::String(_) => Ok(raw.clone()),
            Value::Number(n) => Ok(Value::String(n.to_string())),
            _ => wrong(path, "a str"),
        },
        Ty::Enum(name) => {
            let def = &schema.enums[name];
            let Value::String(word) = raw else {
                return wrong(path, "a word");
            };
            match def.words.iter().find(|(_, w)| w == word) {
                Some((member, _)) => Ok(Value::String(member.clone())),
                None if def.unknown => Ok(Value::String("Unknown".into())),
                None => Err(format!(
                    "{} is `{word}`, a {name} this plugin does not know",
                    at(path)
                )),
            }
        }
        Ty::List(item) => {
            let Value::Array(items) = raw else {
                return wrong(path, "a list");
            };
            let mut out = Vec::with_capacity(items.len());
            for (n, element) in items.iter().enumerate() {
                path.push(format!("[{n}]"));
                out.push(value(schema, item, element, path)?);
                path.pop();
            }
            Ok(Value::Array(out))
        }
        Ty::Struct(name) => {
            let fields = &schema.structs[name];
            let none = Map::new();
            let object = match raw {
                Value::Object(object) => object,
                _ if schema.plain.contains(name) => &none,
                _ => return wrong(path, "an object"),
            };
            let plain = !raw.is_object();
            let mut out = Map::new();
            for field in fields {
                path.push(field.name.clone());
                let present = object.get(&field.name).filter(|v| !v.is_null());
                let shaped = match present {
                    Some(raw) => value(schema, &field.ty, raw, path)?,
                    None if field.optional => Value::Null,
                    None if plain => match &field.ty {
                        Ty::Enum(e) if schema.enums[e].unknown => Value::String("Unknown".into()),
                        _ => return Err(format!("{} is missing", at(path))),
                    },
                    None => return Err(format!("{} is missing", at(path))),
                };
                path.pop();
                out.insert(field.name.clone(), shaped);
            }
            Ok(Value::Object(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A photo of a supergroup's message, as Telegram sends one, replying to a text with
    /// entities.
    fn photo_reply() -> Value {
        json!({
            "update_id": 9001,
            "message": {
                "message_id": 4711,
                "from": {"id": 111111111, "is_bot": false, "first_name": "Anna",
                         "last_name": "Lindqvist", "username": "annal",
                         "language_code": "sv"},
                "chat": {"id": -1001234567890_i64, "title": "Drift 🚀", "type": "supergroup"},
                "date": 1794218280,
                "reply_to_message": {
                    "message_id": 4710,
                    "from": {"id": 222222222, "is_bot": false, "first_name": "陳"},
                    "chat": {"id": -1001234567890_i64, "title": "Drift 🚀",
                             "type": "supergroup"},
                    "date": 1794218200,
                    "text": "what broke? @annal",
                    "entities": [{"type": "mention", "offset": 12, "length": 6},
                                 {"type": "bold", "offset": 0, "length": 4}]
                },
                "photo": [
                    {"file_id": "small", "file_unique_id": "s", "file_size": 1290,
                     "width": 90, "height": 68},
                    {"file_id": "large", "file_unique_id": "l", "width": 1280, "height": 960}
                ],
                "caption": "デプロイ failed ⬇",
                "caption_entities": [{"type": "text_link", "offset": 0, "length": 3,
                                      "url": "https://example.com"}],
                "a_field_from_bot_api_99": {"x": 1}
            }
        })
    }

    /// Every declared field of every struct on the way is present, `null` or typed; the field
    /// a later Bot API adds is gone.
    #[test]
    fn a_photo_reply_with_entities_has_every_declared_field() {
        let update = shape("Update", &photo_reply()).unwrap();
        assert_eq!(update["update_id"], 9001);
        assert_eq!(update["edited_message"], Value::Null);
        let message = &update["message"];
        assert!(message.get("a_field_from_bot_api_99").is_none());
        assert_eq!(message["message_id"], 4711);
        assert_eq!(message["text"], Value::Null);
        assert_eq!(message["caption"], "デプロイ failed ⬇");
        assert_eq!(message["chat"]["id"], -1001234567890_i64);
        assert_eq!(message["chat"]["type"], "Supergroup");
        assert_eq!(message["chat"]["username"], Value::Null);
        assert_eq!(message["from"]["is_bot"], false);
        assert_eq!(message["photo"][1]["file_size"], Value::Null);
        assert_eq!(message["photo"][1]["width"], 1280);
        let reply = &message["reply_to_message"];
        assert_eq!(reply["text"], "what broke? @annal");
        assert_eq!(reply["reply_to_message"], Value::Null);
        assert_eq!(reply["entities"][0]["type"], "Mention");
        assert_eq!(reply["entities"][1]["type"], "Bold");
        assert_eq!(reply["entities"][1]["url"], Value::Null);
        assert_eq!(message["caption_entities"][0]["type"], "Text_Link");
        assert_eq!(message["caption_entities"][0]["url"], "https://example.com");
        // The reply's own fields are every one of a Message's.
        let fields: Vec<&String> = message.as_object().unwrap().keys().collect();
        let nested: Vec<&String> = reply.as_object().unwrap().keys().collect();
        assert_eq!(fields, nested);
    }

    /// A merged kind is one struct with every kind's fields: an administrator's, read as a
    /// `ChatMember`, has the owner's and the banned member's fields as `null`.
    #[test]
    fn a_chat_member_kind_gets_every_merged_field() {
        let member = shape(
            "ChatMember",
            &json!({"status": "administrator",
                    "user": {"id": 1, "is_bot": true, "first_name": "afkd"},
                    "can_be_edited": true, "is_anonymous": false, "can_manage_chat": true,
                    "can_delete_messages": true, "can_manage_video_chats": false,
                    "can_restrict_members": true, "can_promote_members": false,
                    "can_change_info": true, "can_invite_users": true,
                    "can_post_stories": false, "can_edit_stories": false,
                    "can_delete_stories": false}),
        )
        .unwrap();
        assert_eq!(member["status"], "Administrator");
        assert_eq!(member["can_be_edited"], true);
        assert_eq!(member["until_date"], Value::Null, "the banned member's");
        assert_eq!(member["is_member"], Value::Null, "the restricted member's");
        assert_eq!(member["custom_title"], Value::Null);
        // The same fields as a member of another kind.
        let other = shape(
            "ChatMember",
            &json!({"status": "left", "user": {"id": 2, "is_bot": false, "first_name": "Ola"}}),
        )
        .unwrap();
        assert_eq!(other["status"], "Left");
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&member), keys(&other));
    }

    /// A word newer than the manifest's Bot API version reads as `Unknown`, so a new value
    /// never fails a run.
    #[test]
    fn an_unrecognised_enum_word_is_unknown() {
        let update = shape(
            "Update",
            &json!({"update_id": 1, "message": {
                "message_id": 5, "date": 1, "text": "hej",
                "chat": {"id": 7, "type": "telepathic_group"},
                "entities": [{"type": "hologram", "offset": 0, "length": 3}]}}),
        )
        .unwrap();
        assert_eq!(update["message"]["chat"]["type"], "Unknown");
        assert_eq!(update["message"]["entities"][0]["type"], "Unknown");
    }

    /// Telegram's field-less objects arrive as `{}` and are `true`.
    #[test]
    fn a_fieldless_object_is_true() {
        let update = shape(
            "Update",
            &json!({"update_id": 2, "message": {
                "message_id": 6, "date": 1, "chat": {"id": 7, "type": "supergroup"},
                "forum_topic_closed": {}}}),
        )
        .unwrap();
        assert_eq!(update["message"]["forum_topic_closed"], true);
        assert_eq!(update["message"]["forum_topic_reopened"], Value::Null);
    }

    /// A number is a string where the type is `str`, and a string stays one.
    #[test]
    fn a_number_is_a_string_where_the_type_is_str() {
        let reply = shape(
            "ReplyParameters",
            &json!({"message_id": 4, "chat_id": -1001234567890_i64}),
        )
        .unwrap();
        assert_eq!(reply["chat_id"], "-1001234567890");
        let named = shape(
            "ReplyParameters",
            &json!({"message_id": 4, "chat_id": "@ops"}),
        )
        .unwrap();
        assert_eq!(named["chat_id"], "@ops");
    }

    /// A required field Telegram left out is an error naming its path.
    #[test]
    fn a_missing_required_field_names_its_path() {
        let missing = json!({"update_id": 3, "message": {
            "message_id": 6, "date": 1, "chat": {"type": "private"}}});
        assert_eq!(
            shape("Update", &missing).unwrap_err(),
            "message.chat.id is missing"
        );
        let wrong = json!({"update_id": 3, "message": {
            "message_id": 6, "date": 1, "chat": {"id": 7, "type": "private"},
            "photo": [{"file_id": "a", "file_unique_id": "b", "width": "wide", "height": 1}]}});
        assert_eq!(
            shape("Update", &wrong).unwrap_err(),
            "message.photo[0].width is not an int"
        );
        assert!(shape("Update", &json!({"message": {}}))
            .unwrap_err()
            .starts_with("update_id"));
        assert!(shape("Nonsense", &json!({}))
            .unwrap_err()
            .contains("Nonsense"));
    }

    /// A `RichText` Telegram sends as a plain string reads as the struct, its fields `null`.
    #[test]
    fn a_plain_string_where_a_kinds_type_is_expected_reads_as_unknown() {
        let text = shape("RichTextBold", &json!({"type": "bold", "text": "plain"})).unwrap();
        assert_eq!(text["type"], "Bold");
        assert_eq!(text["text"]["type"], "Unknown");
        assert_eq!(text["text"]["url"], Value::Null);
        let nested = shape("RichTextBold", &json!({"type": "bold", "text": ["a", "b"]})).unwrap();
        assert_eq!(nested["text"]["type"], "Unknown");
    }

    /// The generator writes every enum's `Unknown` once, and every struct's fields typed with
    /// types the schema has.
    #[test]
    fn the_schema_reads_whole() {
        let schema = schema().unwrap();
        assert!(schema.structs.contains_key("Update"));
        assert!(schema.structs.len() > 300 && schema.enums.len() > 40);
        for (name, fields) in &schema.structs {
            for field in fields {
                let mut ty = &field.ty;
                while let Ty::List(inner) = ty {
                    ty = inner;
                }
                if let Ty::Struct(of) = ty {
                    assert!(
                        schema.structs.contains_key(of),
                        "{name}.{}: {of}",
                        field.name
                    );
                }
            }
        }
    }
}
