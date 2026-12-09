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
//!
//! [`unshape`] goes the other way, for an argument afkd bound to an action's parameter: an
//! enum's member is Telegram's word again, a struct is only its fields that are not `null`
//! (Telegram takes an absent field, not a `null` one), a field-less object's `true` is `{}`,
//! and a list goes item by item; a field Telegram fills with `attach://` (the generator marks
//! it `attach`) that holds an absolute path is uploaded through a hook of the caller's, and is
//! `attach://` and the part's name instead. The schema's `methods` say which method an action is, which
//! parameters it takes, which of them hold a file and what it gives back.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{Map, Number, Value};

/// The schema the generator wrote beside the manifest.
const SCHEMA: &str = include_str!("bot_api.json");

/// A type as the manifest writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ty {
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

/// One field of a struct: its name, its type, whether it is optional (`T?`), whether it is a
/// type Telegram gives no fields, which it writes `{}`, and whether Telegram fills it with
/// `attach://<name>` for a file uploaded in the same request.
#[derive(Debug)]
struct Field {
    name: String,
    ty: Ty,
    optional: bool,
    fieldless: bool,
    attach: bool,
}

/// What [`unshape`] calls for an absolute path in a field that takes `attach://`: it uploads
/// the file as a part of the request and gives the part's name, or the sentence refusing it.
pub(crate) type Upload<'a> = &'a mut dyn FnMut(&str) -> Result<String, String>;

/// How an action's parameter that takes a file is sent: a plain `InputFile` is only ever a
/// path, and an `InputFile or String` is a path or, when it is not one, a file id or a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileParam {
    Path,
    PathOrId,
}

/// One parameter of an action, after `bot`.
#[derive(Debug)]
pub(crate) struct Param {
    /// The parameter's name in the manifest, which a call names it by.
    pub(crate) name: String,
    /// The name Telegram knows it by, which the request body names it by: the same as `name`
    /// but for a parameter afkd reserves the name of (`ok` is `is_ok`).
    pub(crate) wire: String,
    pub(crate) ty: Ty,
    /// Set for a parameter that takes a file.
    pub(crate) file: Option<FileParam>,
}

/// What an action gives back: its type, and whether Telegram may answer `true` instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Returns {
    pub(crate) ty: Ty,
    pub(crate) optional: bool,
}

/// An action as the schema has it: the Bot API method it calls, its parameters in the
/// manifest's order and its result (`None` for an action that gives nothing).
#[derive(Debug)]
pub(crate) struct Method {
    pub(crate) method: String,
    pub(crate) params: Vec<Param>,
    pub(crate) returns: Option<Returns>,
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
    /// Each action by its lower_snake name.
    methods: HashMap<String, Method>,
}

/// The action `name` is, by the schema, or `None` for a name that is no Bot API method.
pub(crate) fn method(name: &str) -> Result<Option<&'static Method>, String> {
    Ok(schema()?.methods.get(name))
}

/// The names of the fields of the object the `Update` field `kind` holds, in the order the Bot
/// API lists them; `None` for a kind the schema lacks, or one that holds no object.
pub(crate) fn kind_fields(kind: &str) -> Option<Vec<&'static str>> {
    let schema = schema().ok()?;
    let field = schema
        .structs
        .get("Update")?
        .iter()
        .find(|field| field.name == kind)?;
    let Ty::Struct(name) = &field.ty else {
        return None;
    };
    Some(
        schema
            .structs
            .get(name)?
            .iter()
            .map(|field| field.name.as_str())
            .collect(),
    )
}

/// The type the manifest writes as `text`, `list[ReactionType]`: how a test names one.
#[cfg(test)]
pub(crate) fn ty_of(text: &str) -> Result<Ty, String> {
    Ok(parse_ty(text, schema()?)?.0)
}

/// Every action the schema has, by name.
#[cfg(test)]
pub(crate) fn method_names() -> Result<Vec<&'static str>, String> {
    Ok(schema()?.methods.keys().map(String::as_str).collect())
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
        methods: HashMap::new(),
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
                fieldless: field["fieldless"].as_bool().unwrap_or(false),
                attach: field["attach"].as_bool().unwrap_or(false),
            });
        }
        schema.structs.insert(name.clone(), out);
    }
    for (action, def) in object("methods")? {
        let mut params = Vec::new();
        for param in def["params"].as_array().ok_or("a method with no params")? {
            let name = param["name"].as_str().unwrap_or("").to_string();
            params.push(Param {
                wire: param["wire"].as_str().unwrap_or(&name).to_string(),
                name,
                ty: parse_ty(param["type"].as_str().unwrap_or(""), &schema)?.0,
                file: match param["file"].as_str() {
                    Some("path") => Some(FileParam::Path),
                    Some("path_or_id") => Some(FileParam::PathOrId),
                    Some(other) => return Err(format!("`{action}` has a file of kind `{other}`")),
                    None => None,
                },
            });
        }
        let returns = match def["returns"].as_str() {
            Some(text) => {
                let (ty, optional) = parse_ty(text, &schema)?;
                Some(Returns { ty, optional })
            }
            None => None,
        };
        schema.methods.insert(
            action.clone(),
            Method {
                method: def["method"].as_str().unwrap_or("").to_string(),
                params,
                returns,
            },
        );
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

/// `raw`, what Telegram answered a method with, as the value of the type `ty` it gives back: a
/// struct's name, or a list of them.
pub(crate) fn shape_as(ty: &Ty, raw: &Value) -> Result<Value, String> {
    value(schema()?, ty, raw, &mut Vec::new())
}

/// The argument `value` afkd bound to a parameter of the manifest type `ty`, as the JSON Telegram
/// takes: an enum's member is Telegram's word, a struct holds only its fields that are not
/// `null`, a field-less one's `true` is `{}` (and its `false` nothing), and a list is each of its
/// items so. A field Telegram fills with `attach://` that holds an absolute path is handed to
/// `upload`, and is `attach://` and the part's name it gave; any other value of it (a file id, a
/// URL, a relative path) goes as it is. A refusal of `upload` is prefixed with the path of the
/// field in the value, `[0].media`.
pub(crate) fn unshape(ty: &Ty, value: &Value, upload: Upload) -> Result<Value, String> {
    unshaped(schema()?, ty, value, &mut Vec::new(), upload)
}

fn unshaped(
    schema: &Schema,
    ty: &Ty,
    raw: &Value,
    path: &mut Vec<String>,
    upload: Upload,
) -> Result<Value, String> {
    let wrong = |path: &[String], what: &str| Err(format!("{} is not {what}", at(path)));
    match ty {
        Ty::Int | Ty::Float | Ty::Bool | Ty::Str => Ok(raw.clone()),
        Ty::Enum(name) => {
            let Value::String(member) = raw else {
                return wrong(path, "a word");
            };
            match schema.enums[name].words.iter().find(|(m, _)| m == member) {
                Some((_, word)) => Ok(Value::String(word.clone())),
                None => Err(format!(
                    "{} is `{member}`, which is no member of {name}",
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
                out.push(unshaped(schema, item, element, path, upload)?);
                path.pop();
            }
            Ok(Value::Array(out))
        }
        Ty::Struct(name) => {
            let Value::Object(object) = raw else {
                return wrong(path, "an object");
            };
            let fields = &schema.structs[name];
            for key in object.keys() {
                if !fields.iter().any(|f| &f.name == key) {
                    path.push(key.clone());
                    return Err(format!("{} is no field of {name}", at(path)));
                }
            }
            let mut out = Map::new();
            for field in fields {
                let Some(raw) = object.get(&field.name).filter(|v| !v.is_null()) else {
                    continue;
                };
                path.push(field.name.clone());
                if field.fieldless {
                    match raw {
                        Value::Bool(true) => {
                            out.insert(field.name.clone(), Value::Object(Map::new()));
                        }
                        Value::Bool(false) => {}
                        _ => return wrong(path, "a bool"),
                    }
                } else if let (true, Value::String(file)) = (field.attach, raw) {
                    let sent = if std::path::Path::new(file).is_absolute() {
                        let part = upload(file).map_err(|e| format!("{}: {e}", at(path)))?;
                        format!("attach://{part}")
                    } else {
                        file.clone()
                    };
                    out.insert(field.name.clone(), Value::String(sent));
                } else {
                    let sent = unshaped(schema, &field.ty, raw, path, upload)?;
                    out.insert(field.name.clone(), sent);
                }
                path.pop();
            }
            Ok(Value::Object(out))
        }
    }
}

/// Where in the object a problem is: `message.chat.id`, `message.photo[1].width`.
fn at(path: &[String]) -> String {
    if path.is_empty() {
        return "the value".into();
    }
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

    /// [`super::unshape`] with a hook that panics: a value that holds no path uploads nothing.
    fn unshape(ty: &Ty, value: &Value) -> Result<Value, String> {
        super::unshape(ty, value, &mut |path| panic!("uploaded {path}"))
    }

    /// The fields of the struct `name` that carry the `attach` mark.
    fn attached(name: &str) -> Vec<&'static str> {
        schema().unwrap().structs[name]
            .iter()
            .filter(|f| f.attach)
            .map(|f| f.name.as_str())
            .collect()
    }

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

    /// An enum's member is Telegram's word again, whatever it was spelled to be a member.
    #[test]
    fn an_enum_member_is_telegrams_word() {
        let parse_mode = ty_of("ParseMode").unwrap();
        assert_eq!(
            unshape(&parse_mode, &json!("Markdown_V2")).unwrap(),
            "MarkdownV2"
        );
        assert_eq!(unshape(&parse_mode, &json!("Html")).unwrap(), "HTML");
        assert_eq!(
            unshape(&parse_mode, &json!("Markdown")).unwrap(),
            "Markdown"
        );
        let updates = ty_of("list[UpdateType]").unwrap();
        assert_eq!(
            unshape(&updates, &json!(["Message", "Edited_Message"])).unwrap(),
            json!(["message", "edited_message"])
        );
        let e = unshape(&parse_mode, &json!("MarkdownV2")).unwrap_err();
        assert_eq!(
            e,
            "the value is `MarkdownV2`, which is no member of ParseMode"
        );
        // A member Telegram never sends as a word of its own is no word to send.
        let reaction = ty_of("ReactionTypeType").unwrap();
        assert!(unshape(&reaction, &json!("Unknown")).is_err());
    }

    /// A struct is only its fields that are not `null`, down through its lists and structs,
    /// and a field-less field's `true` is `{}`: a `ReplyMarkup` with a button of a game.
    #[test]
    fn a_struct_keeps_only_its_non_null_fields_and_a_fieldless_true_is_braces() {
        let markup = ty_of("ReplyMarkup").unwrap();
        let button = |extra: Value| {
            let mut button = json!({"text": "Play", "url": null, "callback_data": null,
                                    "callback_game": null, "pay": null});
            for (k, v) in extra.as_object().unwrap() {
                button[k] = v.clone();
            }
            button
        };
        let sent = unshape(
            &markup,
            &json!({"inline_keyboard": [[button(json!({"callback_game": true})),
                                         button(json!({"url": "https://example.com",
                                                       "callback_game": false}))]],
                    "keyboard": null, "remove_keyboard": null, "force_reply": null}),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!({"inline_keyboard": [[
                {"text": "Play", "callback_game": {}},
                {"text": "Play", "url": "https://example.com"}]]}),
            "a field-less field of false is nothing, and a null is no field"
        );
    }

    /// A list of structs goes item by item, each with its enum a word.
    #[test]
    fn a_list_of_reactions_goes_item_by_item() {
        let reaction = ty_of("list[ReactionType]").unwrap();
        let sent = unshape(
            &reaction,
            &json!([{"type": "Emoji", "emoji": "👍", "custom_emoji_id": null},
                    {"type": "Custom_Emoji", "emoji": null, "custom_emoji_id": "5368"}]),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!([{"type": "emoji", "emoji": "👍"},
                   {"type": "custom_emoji", "custom_emoji_id": "5368"}])
        );
        assert_eq!(unshape(&reaction, &json!([])).unwrap(), json!([]));
    }

    /// A value that is not its type, or a field the struct has not, is refused naming where.
    #[test]
    fn a_value_that_is_not_its_type_is_refused_naming_its_path() {
        let reaction = ty_of("list[ReactionType]").unwrap();
        assert_eq!(
            unshape(&reaction, &json!([{"type": "Emoji"}, {"typ": "Emoji"}])).unwrap_err(),
            "[1].typ is no field of ReactionType"
        );
        assert_eq!(
            unshape(&reaction, &json!({"type": "Emoji"})).unwrap_err(),
            "the value is not a list"
        );
        let markup = ty_of("ReplyMarkup").unwrap();
        assert_eq!(
            unshape(
                &markup,
                &json!({"inline_keyboard": [[{"callback_game": "yes"}]]})
            )
            .unwrap_err(),
            "inline_keyboard[0][0].callback_game is not a bool"
        );
    }

    /// The generator marks the fields whose description says `attach://`, and a merged struct
    /// carries the mark of any kind it merges; a caption has none.
    #[test]
    fn the_attach_mark_is_on_the_fields_telegram_fills_with_attach() {
        assert_eq!(attached("InputMediaPhoto"), ["media"]);
        assert_eq!(attached("InputMediaVideo"), ["media", "thumbnail", "cover"]);
        assert_eq!(attached("InputMediaLivePhoto"), ["media", "photo"]);
        assert!(attached("SendMediaGroupMedia").contains(&"media"));
        assert!(attached("SendMediaGroupMedia").contains(&"thumbnail"));
        assert!(attached("InputPaidMedia").contains(&"media"));
        assert!(attached("InputPaidMedia").contains(&"photo"));
        assert!(attached("InputPollMedia").contains(&"media"));
        assert!(attached("InputPollOptionMedia").contains(&"media"));
        for name in [
            "InputMediaPhoto",
            "InputMediaVideo",
            "SendMediaGroupMedia",
            "InputPaidMedia",
            "InputPollMedia",
            "InputPollOptionMedia",
        ] {
            assert!(!attached(name).contains(&"caption"), "{name}");
            assert!(!attached(name).contains(&"type"), "{name}");
        }
    }

    /// A path in a field that takes `attach://` is uploaded once, as the part the hook names;
    /// a file id, a URL or a relative path stays as it is.
    #[test]
    fn a_path_in_an_attach_field_is_uploaded_and_anything_else_is_sent_as_it_is() {
        let group = ty_of("list[SendMediaGroupMedia]").unwrap();
        let mut uploaded = Vec::new();
        let sent = super::unshape(
            &group,
            &json!([{"type": "Photo", "media": "/tmp/dashboard.png", "caption": "bild"},
                    {"type": "Video", "media": "BAACAgQAAxk", "thumbnail": null}]),
            &mut |path| {
                uploaded.push(path.to_string());
                Ok(format!("file{}", uploaded.len() - 1))
            },
        )
        .unwrap();
        assert_eq!(uploaded, ["/tmp/dashboard.png"]);
        assert_eq!(
            sent,
            json!([{"type": "photo", "media": "attach://file0", "caption": "bild"},
                   {"type": "video", "media": "BAACAgQAAxk"}])
        );
        let single = ty_of("InputMediaVideo").unwrap();
        for file in [
            "https://example.com/a.mp4",
            "a/relative.mp4",
            "attach://file9",
        ] {
            let sent = unshape(&single, &json!({"type": "Video", "media": file})).unwrap();
            assert_eq!(sent, json!({"type": "video", "media": file}));
        }
    }

    /// An option of a poll holds its file two structs down; every refusal of the hook names
    /// where in the parameter the path was.
    #[test]
    fn a_poll_options_media_is_reached_and_a_refusal_names_its_path() {
        let options = ty_of("list[InputPollOption]").unwrap();
        let mut next = 0;
        let sent = super::unshape(
            &options,
            &json!([{"text": "a"},
                    {"text": "b", "media": {"type": "Photo", "media": "/tmp/b.png",
                                            "thumbnail": "/tmp/t.jpg"}}]),
            &mut |_| {
                next += 1;
                Ok(format!("file{}", next - 1))
            },
        )
        .unwrap();
        assert_eq!(
            sent,
            json!([{"text": "a"},
                   {"text": "b", "media": {"type": "photo", "media": "attach://file0",
                                           "thumbnail": "attach://file1"}}])
        );
        let refused = super::unshape(
            &options,
            &json!([{"text": "a"},
                    {"text": "b", "media": {"type": "Photo", "media": "/nowhere/b.png"}}]),
            &mut |path| Err(format!("cannot read {path}")),
        )
        .unwrap_err();
        assert_eq!(refused, "[1].media.media: cannot read /nowhere/b.png");
        let group = ty_of("list[SendMediaGroupMedia]").unwrap();
        let refused = super::unshape(
            &group,
            &json!([{"type": "Photo", "media": "/nowhere/a.png"}]),
            &mut |path| Err(format!("cannot read {path}")),
        )
        .unwrap_err();
        assert_eq!(refused, "[0].media: cannot read /nowhere/a.png");
    }

    /// Every action has the method it calls, its parameters typed with types the schema has, and
    /// a file parameter only where it is a `str`.
    #[test]
    fn the_methods_read_whole() {
        let schema = schema().unwrap();
        assert_eq!(schema.methods.len(), 194);
        let returns = |action: &str| schema.methods[action].returns.as_ref().map(|r| &r.ty);
        for (action, ty) in [
            ("send_rich_message", "Message"),
            ("send_game", "Message"),
            ("send_invoice", "Message"),
            ("get_my_star_balance", "StarAmount"),
            ("get_star_transactions", "StarTransactions"),
            ("get_available_gifts", "Gifts"),
            ("get_user_gifts", "OwnedGifts"),
            ("get_chat_gifts", "OwnedGifts"),
            ("get_unique_gift", "UniqueGift"),
            ("get_business_connection", "BusinessConnection"),
            ("get_business_account_star_balance", "StarAmount"),
            ("get_business_account_gifts", "OwnedGifts"),
            ("post_story", "Story"),
            ("repost_story", "Story"),
            ("edit_story", "Story"),
            ("send_sticker", "Message"),
            ("get_sticker_set", "StickerSet"),
            ("upload_sticker_file", "File"),
            ("answer_web_app_query", "SentWebAppMessage"),
            ("save_prepared_inline_message", "PreparedInlineMessage"),
            ("save_prepared_keyboard_button", "PreparedKeyboardButton"),
        ] {
            assert_eq!(returns(action), Some(&Ty::Struct(ty.into())), "{action}");
        }
        assert_eq!(
            returns("get_custom_emoji_stickers"),
            Some(&Ty::List(Box::new(Ty::Struct("Sticker".into()))))
        );
        assert_eq!(returns("create_invoice_link"), Some(&Ty::Str));
        // Rich messages, Passport and games: the scores are a list, the score set is optional,
        // and the draft and the Passport errors give nothing.
        assert_eq!(
            returns("get_game_high_scores"),
            Some(&Ty::List(Box::new(Ty::Struct("GameHighScore".into()))))
        );
        assert_eq!(
            returns("set_game_score"),
            Some(&Ty::Struct("Message".into()))
        );
        assert_eq!(
            schema.methods["set_game_score"]
                .returns
                .as_ref()
                .map(|r| r.optional),
            Some(true)
        );
        assert_eq!(returns("send_rich_message_draft"), None);
        assert_eq!(returns("set_passport_data_errors"), None);
        for action in [
            "answer_shipping_query",
            "answer_pre_checkout_query",
            "refund_star_payment",
            "edit_user_star_subscription",
            "send_gift",
            "gift_premium_subscription",
            "convert_gift_to_stars",
            "upgrade_gift",
            "transfer_gift",
            "read_business_message",
            "delete_business_messages",
            "set_business_account_name",
            "set_business_account_username",
            "set_business_account_bio",
            "set_business_account_profile_photo",
            "remove_business_account_profile_photo",
            "set_business_account_gift_settings",
            "transfer_business_account_stars",
            "delete_business_account_gift",
            "delete_story",
            "create_new_sticker_set",
            "add_sticker_to_set",
            "set_sticker_position_in_set",
            "delete_sticker_from_set",
            "replace_sticker_in_set",
            "set_sticker_emoji_list",
            "set_sticker_keywords",
            "set_sticker_mask_position",
            "set_sticker_set_title",
            "set_sticker_set_thumbnail",
            "set_custom_emoji_sticker_set_thumbnail",
            "delete_sticker_set",
            "answer_inline_query",
        ] {
            assert_eq!(returns(action), None, "{action}");
        }
        assert_eq!(returns("get_managed_bot_token"), Some(&Ty::Str));
        assert_eq!(returns("replace_managed_bot_token"), Some(&Ty::Str));
        assert_eq!(
            returns("get_my_commands"),
            Some(&Ty::List(Box::new(Ty::Struct("BotCommand".into()))))
        );
        assert_eq!(
            returns("get_chat_menu_button"),
            Some(&Ty::Struct("MenuButton".into()))
        );
        assert_eq!(
            returns("get_managed_bot_access_settings"),
            Some(&Ty::Struct("BotAccessSettings".into()))
        );
        for setter in [
            "set_managed_bot_access_settings",
            "set_my_settings",
            "set_my_commands",
            "delete_my_commands",
            "set_my_name",
            "set_my_description",
            "set_my_short_description",
            "set_my_profile_photo",
            "remove_my_profile_photo",
            "set_chat_menu_button",
            "set_my_default_administrator_rights",
            "verify_user",
            "verify_chat",
            "remove_user_verification",
            "remove_chat_verification",
        ] {
            assert_eq!(returns(setter), None, "{setter}");
        }
        assert_eq!(returns("get_chat_member_count"), Some(&Ty::Int));
        assert_eq!(
            returns("get_chat_administrators"),
            Some(&Ty::List(Box::new(Ty::Struct("ChatMember".into()))))
        );
        assert_eq!(returns("pin_chat_message"), None);
        assert_eq!(returns("export_chat_invite_link"), Some(&Ty::Str));
        assert_eq!(
            returns("create_chat_invite_link"),
            Some(&Ty::Struct("ChatInviteLink".into()))
        );
        assert_eq!(returns("ban_chat_member"), None);
        assert_eq!(
            returns("send_media_group"),
            Some(&Ty::List(Box::new(Ty::Struct("Message".into()))))
        );
        assert_eq!(
            returns("copy_message"),
            Some(&Ty::Struct("MessageId".into()))
        );
        assert_eq!(
            returns("forward_messages"),
            Some(&Ty::List(Box::new(Ty::Struct("MessageId".into()))))
        );
        assert_eq!(returns("send_chat_action"), None);
        assert_eq!(returns("stop_poll"), Some(&Ty::Struct("Poll".into())));
        assert_eq!(returns("answer_callback_query"), None);
        let param_ty = |action: &str, param: &str| {
            schema.methods[action]
                .params
                .iter()
                .find(|p| p.name == param)
                .map(|p| p.ty.clone())
        };
        assert_eq!(param_ty("send_chat_action", "action"), Some(Ty::Str));
        assert_eq!(
            param_ty("send_gift", "text_parse_mode"),
            Some(Ty::Enum("ParseMode".into()))
        );
        assert_eq!(param_ty("send_invoice", "photo_url"), Some(Ty::Str));
        assert_eq!(
            param_ty("send_poll", "type"),
            Some(Ty::Enum("PollType".into()))
        );
        assert_eq!(param_ty("send_message_draft", "chat_id"), Some(Ty::Int));
        assert_eq!(
            param_ty("send_rich_message_draft", "chat_id"),
            Some(Ty::Int)
        );
        assert_eq!(param_ty("set_game_score", "chat_id"), Some(Ty::Int));
        assert_eq!(param_ty("get_game_high_scores", "chat_id"), Some(Ty::Int));
        // Telegram writes Integer for these two chat ids, so they are ints, not strs.
        assert_eq!(param_ty("read_business_message", "chat_id"), Some(Ty::Int));
        assert_eq!(param_ty("repost_story", "from_chat_id"), Some(Ty::Int));
        assert_eq!(
            param_ty("post_story", "parse_mode"),
            Some(Ty::Enum("ParseMode".into()))
        );
        // A parameter afkd reserves the name of is renamed in the manifest, and sent as
        // Telegram's own.
        let wire = |action: &str, param: &str| {
            schema.methods[action]
                .params
                .iter()
                .find(|p| p.name == param)
                .map(|p| p.wire.as_str())
        };
        assert_eq!(wire("answer_shipping_query", "is_ok"), Some("ok"));
        assert_eq!(wire("answer_pre_checkout_query", "is_ok"), Some("ok"));
        assert_eq!(wire("answer_pre_checkout_query", "ok"), None);
        assert_eq!(wire("send_message", "text"), Some("text"));
        let get = &schema.methods["get_updates"];
        assert_eq!(get.method, "getUpdates");
        assert_eq!(
            get.returns,
            Some(Returns {
                ty: Ty::List(Box::new(Ty::Struct("Update".into()))),
                optional: false
            })
        );
        let edit = &schema.methods["edit_message_text"];
        assert_eq!(edit.returns.as_ref().map(|r| r.optional), Some(true));
        assert_eq!(schema.methods["delete_message"].returns, None);
        let file = |action: &str, param: &str| {
            schema.methods[action]
                .params
                .iter()
                .find(|p| p.name == param)
                .and_then(|p| p.file)
        };
        assert_eq!(file("set_webhook", "certificate"), Some(FileParam::Path));
        assert_eq!(file("send_photo", "photo"), Some(FileParam::PathOrId));
        assert_eq!(file("send_video", "cover"), Some(FileParam::PathOrId));
        assert_eq!(
            file("send_live_photo", "live_photo"),
            Some(FileParam::PathOrId)
        );
        assert_eq!(file("send_live_photo", "photo"), Some(FileParam::PathOrId));
        assert_eq!(file("send_message", "text"), None);
        assert_eq!(file("send_invoice", "photo_url"), None);
        assert_eq!(file("create_invoice_link", "photo_url"), None);
        assert_eq!(
            file("upload_sticker_file", "sticker"),
            Some(FileParam::Path)
        );
        assert_eq!(file("send_sticker", "sticker"), Some(FileParam::PathOrId));
        assert_eq!(
            file("set_sticker_set_thumbnail", "thumbnail"),
            Some(FileParam::PathOrId)
        );
        assert_eq!(file("set_sticker_position_in_set", "sticker"), None);
        assert_eq!(
            param_ty("set_sticker_set_thumbnail", "format"),
            Some(Ty::Enum("Format".into()))
        );
        assert_eq!(
            param_ty("upload_sticker_file", "sticker_format"),
            Some(Ty::Enum("UploadStickerFileStickerFormat".into()))
        );
        assert_eq!(
            param_ty("create_new_sticker_set", "sticker_type"),
            Some(Ty::Str)
        );
        for (action, method) in &schema.methods {
            for param in &method.params {
                let mut ty = &param.ty;
                while let Ty::List(inner) = ty {
                    ty = inner;
                }
                match ty {
                    Ty::Struct(of) => assert!(schema.structs.contains_key(of), "{action}: {of}"),
                    Ty::Enum(of) => assert!(schema.enums.contains_key(of), "{action}: {of}"),
                    _ => {}
                }
                assert!(
                    param.file.is_none() || param.ty == Ty::Str,
                    "{action}.{}",
                    param.name
                );
            }
        }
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
