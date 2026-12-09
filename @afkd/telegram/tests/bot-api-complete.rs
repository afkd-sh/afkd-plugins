//! The plugin covers the kept Bot API page whole, and says which of it it does not act on yet.
//!
//! The page is `bot-api/bot-api-10.5.html`. It is read here by a scan of its own, and the Bot
//! API's mapping (the type rules, the kinds, the fixed words) is written out here a second time,
//! apart from the generator's: so a type, field or word the generator forgot, mistyped or was told
//! to drop shows as a difference between the two.
//!
//! - **The manifest** is read by line. Every struct, field, enum and member the rules give is
//!   there as the rules type it, and the manifest holds no struct, field or enum they do not give.
//! - **The methods**: a method is done when the manifest has an action named for it in lower_snake
//!   that takes `bot` first, and then its parameters and its `returns` are Telegram's, the result
//!   read from the sentences of the method's description. Every other method is a line of
//!   `bot-api/bot-api-pending.txt`, and a line of it is a method of the page that is not done.
//! - **The generator** finds its two outputs, the manifest block and `src/bot_api.json`, as the
//!   page gives them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

const PAGE: &str = include_str!("../bot-api/bot-api-10.5.html");
const PENDING: &str = include_str!("../bot-api/bot-api-pending.txt");
const MANIFEST: &str = include_str!("../afkd-plugin.toml");

// ---------------------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------------------

/// A link in running text is kept as `OPEN anchor MID text CLOSE`, so a sentence knows what it
/// links to.
const OPEN: char = '\u{1}';
const MID: char = '\u{2}';
const CLOSE: char = '\u{3}';

fn entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "raquo" => '»',
        "laquo" => '«',
        _ => return None,
    })
}

/// The text of some HTML: tags gone, entities read, spaces collapsed, links marked.
fn text(html: &str) -> String {
    let mut out = String::new();
    let mut chars = html.chars();
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                let tag: String = chars.by_ref().take_while(|&t| t != '>').collect();
                if let Some(rest) = tag.strip_prefix("a ") {
                    out.push(OPEN);
                    if let Some(at) = rest.find("href=\"#") {
                        let href = &rest[at + 7..];
                        out.push_str(&href[..href.find('"').unwrap_or(href.len())]);
                    }
                    out.push(MID);
                } else if tag == "/a" {
                    out.push(CLOSE);
                } else if tag.starts_with("br") {
                    out.push(' ');
                }
            }
            '&' => {
                let rest = chars.as_str();
                let named = rest
                    .find(';')
                    .filter(|&end| end <= 10)
                    .and_then(|end| entity(&rest[..end]).map(|ch| (ch, end)));
                match named {
                    Some((ch, end)) => {
                        out.push(ch);
                        chars = rest[end + 1..].chars();
                    }
                    None => out.push('&'),
                }
            }
            _ => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` without its link marks.
fn plain(marked: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in marked.chars() {
        match c {
            OPEN => inside = true,
            MID => inside = false,
            CLOSE => {}
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The anchors a marked text links to, in order.
fn anchors_of(marked: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = marked;
    while let Some(open) = rest.find(OPEN) {
        let after = &rest[open + OPEN.len_utf8()..];
        let Some(mid) = after.find(MID) else { break };
        if mid > 0 {
            out.push(after[..mid].to_string());
        }
        rest = &after[mid + MID.len_utf8()..];
    }
    out
}

/// What lies between each `<tag>` and its `</tag>` in `html`.
fn inner<'a>(html: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at + open.len()..];
        // `<table class="table">` is a table; `<tbody>` is not.
        let Some(gt) = after.find('>').filter(|_| after.starts_with(['>', ' '])) else {
            rest = after;
            continue;
        };
        let after = &after[gt + 1..];
        let Some(end) = after.find(&close) else { break };
        out.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    out
}

/// The type a Type cell writes.
#[derive(Clone, PartialEq, Debug)]
enum Ty {
    Int,
    Float,
    Bool,
    Str,
    /// A plain `InputFile`, which is a path.
    File,
    Obj(String),
    List(Box<Ty>),
    /// One of several objects with no name of their own, and the field they are the type of.
    Union(Vec<String>, String),
    Enum(String),
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    ty: Ty,
    optional: bool,
    doc: String,
}

struct Type {
    name: String,
    fields: Vec<Field>,
    kinds: Option<Vec<String>>,
}

struct Method {
    name: String,
    params: Vec<Field>,
    /// The anchors its description says it returns.
    results: Vec<String>,
    /// The sentences of its description that say it returns something, links marked.
    sentences: Vec<String>,
    /// What it gives back, by the rule of [`returns_of`], set once the page is read.
    returns: Result<Option<String>, String>,
}

struct Page {
    types: Vec<Type>,
    methods: Vec<Method>,
    anchors: BTreeMap<String, String>,
    styles: Vec<String>,
}

fn parse_ty(cell: &str, fname: &str) -> Ty {
    let cell = cell.trim();
    if let Some(rest) = cell.strip_prefix("Array of ") {
        return Ty::List(Box::new(parse_ty(rest, fname)));
    }
    let joined = cell.replace(" or ", ",").replace(" and ", ",");
    let names: Vec<&str> = joined
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    let scalar = |n: &str| match n {
        "Integer" => Some(Ty::Int),
        "Float" | "Float number" => Some(Ty::Float),
        "Boolean" | "True" => Some(Ty::Bool),
        "String" => Some(Ty::Str),
        "InputFile" => Some(Ty::File),
        _ => None,
    };
    if let [one] = names[..] {
        return scalar(one).unwrap_or_else(|| Ty::Obj(one.to_string()));
    }
    let set: BTreeSet<&str> = names.iter().copied().collect();
    if set == BTreeSet::from(["Integer", "String"])
        || set == BTreeSet::from(["InputFile", "String"])
    {
        return Ty::Str;
    }
    assert!(
        names.iter().all(|n| scalar(n).is_none()),
        "`{fname}` is typed `{cell}`, which mixes a scalar with another type"
    );
    Ty::Union(
        set.iter().map(|n| n.to_string()).collect(),
        fname.to_string(),
    )
}

/// The sentences of a paragraph.
fn sentences(par: &str) -> Vec<String> {
    let chars: Vec<char> = par.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..chars.len() {
        let ends = matches!(chars[i], '.' | '!' | '?')
            && chars.get(i + 1) == Some(&' ')
            && chars.get(i + 2).is_some_and(|c| c.is_uppercase());
        if ends {
            out.push(chars[start..=i].iter().collect());
            start = i + 2;
        }
    }
    out.push(chars[start..].iter().collect());
    out
}

fn page() -> Page {
    let from = PAGE
        .find("name=\"getting-updates\"")
        .expect("the page has a Getting updates section");
    let mut page = Page {
        types: Vec::new(),
        methods: Vec::new(),
        anchors: BTreeMap::new(),
        styles: Vec::new(),
    };
    let mut in_formatting = false;
    // Each heading opens a chunk that runs to the next heading of any level, or the rule.
    let mut chunks = PAGE[from..].split("<h");
    chunks.next();
    for chunk in chunks {
        if let Some(rest) = chunk.strip_prefix('6') {
            let rest = rest.strip_prefix('>').unwrap_or(rest);
            let (heading, _) = rest.split_once("</h6>").unwrap_or((rest, ""));
            if let Some(style) = plain(&text(heading)).strip_suffix(" style") {
                if in_formatting {
                    page.styles.push(style.to_string());
                }
            }
            continue;
        }
        let Some(rest) = chunk.strip_prefix('4') else {
            continue;
        };
        let rest = rest.strip_prefix('>').unwrap_or(rest);
        let (heading, body) = rest.split_once("</h4>").expect("a heading closes");
        let name = plain(&text(heading));
        let anchor = heading
            .split_once("name=\"")
            .and_then(|(_, a)| a.split_once('"'))
            .map(|(a, _)| a.to_string())
            .unwrap_or_default();
        in_formatting = name == "Formatting options";
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        page.anchors.insert(anchor, name.clone());
        let tables: Vec<&str> = inner(body, "table");
        assert!(tables.len() <= 1, "`{name}` has {} tables", tables.len());
        let rows: Vec<&str> = tables.first().map(|t| inner(t, "tr")).unwrap_or_default();
        let head: Vec<String> = rows
            .first()
            .map(|r| inner(r, "th").iter().map(|c| plain(&text(c))).collect())
            .unwrap_or_default();
        let body_rows: Vec<Vec<(String, String)>> = rows
            .iter()
            .skip(1)
            .map(|r| {
                inner(r, "td")
                    .iter()
                    .map(|c| (plain(&text(c)), text(c)))
                    .collect()
            })
            .collect();
        if name.starts_with(|c: char| c.is_lowercase()) {
            let mut params = Vec::new();
            if !rows.is_empty() {
                assert_eq!(
                    head,
                    ["Parameter", "Type", "Required", "Description"],
                    "`{name}`'s table is not a method's"
                );
                for cells in &body_rows {
                    let [(pname, _), (ptype, _), (required, _), (doc, _)] = &cells[..] else {
                        panic!("`{name}` has a row of {} cells", cells.len());
                    };
                    params.push(Field {
                        name: pname.clone(),
                        ty: parse_ty(ptype, pname),
                        optional: required != "Yes",
                        doc: doc.clone(),
                    });
                }
            }
            // What it returns: the links of the sentences that say "return".
            let mut results = Vec::new();
            let mut said = Vec::new();
            let prose = body.split("<blockquote").next().unwrap_or_default();
            for par in inner(prose, "p") {
                for sentence in sentences(&text(par)) {
                    if sentence.to_lowercase().contains("return") {
                        results.extend(anchors_of(&sentence));
                        said.push(sentence);
                    }
                }
            }
            page.methods.push(Method {
                name,
                params,
                results,
                sentences: said,
                returns: Ok(None),
            });
            continue;
        }
        let mut fields = Vec::new();
        if !rows.is_empty() {
            assert_eq!(
                head,
                ["Field", "Type", "Description"],
                "`{name}`'s table is not a type's"
            );
            for cells in &body_rows {
                let [(fname, _), (ftype, _), (doc, _)] = &cells[..] else {
                    panic!("`{name}` has a row of {} cells", cells.len());
                };
                let optional = doc.starts_with("Optional.");
                let doc = doc.strip_prefix("Optional.").unwrap_or(doc).trim();
                fields.push(Field {
                    name: fname.clone(),
                    ty: parse_ty(ftype, fname),
                    optional,
                    doc: doc.to_string(),
                });
            }
        }
        // The kinds a type is one of: a list whose every item is a link and nothing else.
        let kinds = inner(body, "ul")
            .into_iter()
            .map(|list| inner(list, "li"))
            .find(|items| {
                !items.is_empty()
                    && items.iter().all(|i| {
                        let i = i.trim();
                        i.starts_with("<a href=\"#") && i.ends_with("</a>")
                    })
            })
            .map(|items| items.iter().map(|i| plain(&text(i))).collect::<Vec<_>>());
        assert!(
            kinds.is_none() || fields.is_empty(),
            "`{name}` has fields and kinds"
        );
        page.types.push(Type {
            name,
            fields,
            kinds,
        });
    }
    let types: BTreeSet<&str> = page.types.iter().map(|t| t.name.as_str()).collect();
    for method in &mut page.methods {
        method.returns = returns_of(&method.sentences, &page.anchors, &types);
    }
    page
}

/// What a method gives back, read from the sentences of its description that say it returns
/// something, as an afkd type: an object is its type, `Array of X` is `list[X]`, only `True` is
/// nothing (`None`), and an object or `True` is `T?`. A sentence that names no object and no
/// `True` (the 429 `close` may return) is not about the result, unless it says `String`
/// (`exportChatInviteLink` returns the link "as String") or `Integer` (`getChatMemberCount`
/// returns the count): then, with no other result, the result is `str`, or `int`. A method with no
/// sentence that is about its result cannot be placed.
fn returns_of(
    sentences: &[String],
    anchors: &BTreeMap<String, String>,
    types: &BTreeSet<&str>,
) -> Result<Option<String>, String> {
    let mut objs: BTreeSet<String> = BTreeSet::new();
    let (mut array, mut said_true, mut said_string, mut said_integer) =
        (false, false, false, false);
    for sentence in sentences {
        let found: Vec<&String> = anchors_of(sentence)
            .iter()
            .filter_map(|a| anchors.get(a))
            .filter(|n| types.contains(n.as_str()))
            .collect();
        let words = plain(sentence);
        let true_ = words
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == "True");
        if found.is_empty() && !true_ {
            said_string |= words
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == "String");
            said_integer |= words
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == "Integer");
            continue;
        }
        objs.extend(found.into_iter().cloned());
        array |= words.contains("Array of ");
        said_true |= true_;
    }
    let mut objs = objs.into_iter();
    match (objs.next(), objs.next()) {
        (_, Some(_)) => Err("it names more than one result".into()),
        (None, None) if said_true => Ok(None),
        (None, None) if said_string && said_integer => {
            Err("it says both a String and an Integer".into())
        }
        (None, None) if said_string => Ok(Some("str".into())),
        (None, None) if said_integer => Ok(Some("int".into())),
        (None, None) => Err("it says no result".into()),
        (Some(name), None) if array => Ok(Some(format!("list[{name}]"))),
        (Some(name), None) if said_true => Ok(Some(format!("{name}?"))),
        (Some(name), None) => Ok(Some(name)),
    }
}

// ---------------------------------------------------------------------------------------
// The rules, a second copy of the generator's
// ---------------------------------------------------------------------------------------

fn camel(snake: &str) -> String {
    snake
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| w[..1].to_uppercase() + &w[1..])
        .collect()
}

fn lower_snake(method: &str) -> String {
    let mut out = String::new();
    for (i, c) in method.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Telegram's `value` as an Ada_Case member: split at `_` and at a lower-to-upper turn, each word
/// capitalised. `None` for a value that gives no Ada_Case member.
fn member(value: &str) -> Option<String> {
    if !value.starts_with(|c: char| c.is_ascii_alphabetic())
        || !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    for piece in value.split('_').filter(|p| !p.is_empty()) {
        let cs: Vec<char> = piece.chars().collect();
        let mut start = 0;
        for i in 1..cs.len() {
            if cs[i - 1].is_ascii_lowercase() && cs[i].is_ascii_uppercase() {
                words.push(cs[start..i].iter().collect());
                start = i;
            }
        }
        words.push(cs[start..].iter().collect());
    }
    let words: Vec<String> = words
        .iter()
        .map(|w| w[..1].to_uppercase() + &w[1..].to_lowercase())
        .collect();
    let ada = words.iter().all(|w| {
        w.starts_with(|c: char| c.is_ascii_uppercase())
            && w.chars()
                .skip(1)
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    });
    ada.then(|| words.join("_"))
}

/// The members of an enum of `values`, `None` when they do not each give one distinct member.
fn members_of(values: &[String]) -> Option<Vec<String>> {
    let out: Option<Vec<String>> = values.iter().map(|v| member(v)).collect();
    let out = out?;
    (out.iter().collect::<BTreeSet<_>>().len() == out.len()).then_some(out)
}

fn has_word(haystack: &str, word: &str) -> bool {
    haystack.match_indices(word).any(|(at, _)| {
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + word.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        edge(before) && edge(after)
    })
}

/// The words a description lists as the values of its `String`: two or more distinct quoted
/// words, the first after "one of", "can be", "either", "must be" or "currently", or the first
/// two joined by "or" (`“quiz” or “regular”`).
fn listed_values(doc: &str) -> Option<Vec<String>> {
    let first = doc.find('“')?;
    let before = doc[..first].to_lowercase();
    let said = ["one of", "can be", "either", "must be", "currently"]
        .iter()
        .any(|p| has_word(&before, p));
    let after = &doc[first + '“'.len_utf8()..];
    let joined = after
        .find('”')
        .is_some_and(|close| after[close + '”'.len_utf8()..].starts_with(" or “"));
    if !said && !joined {
        return None;
    }
    let mut values: Vec<String> = Vec::new();
    let mut rest = &doc[first..];
    while let Some(open) = rest.find('“') {
        let after = &rest[open + '“'.len_utf8()..];
        let Some(close) = after.find('”') else {
            break;
        };
        let value = &after[..close];
        if !value.is_empty() && !values.iter().any(|v| v == value) {
            values.push(value.to_string());
        }
        rest = &after[close + '”'.len_utf8()..];
    }
    (values.len() >= 2).then_some(values)
}

/// The one word a kind's field says it always is: `always “user”`, `must be photo`.
fn single_word(doc: &str) -> Option<String> {
    let doc = doc.strip_suffix('.').unwrap_or(doc);
    let (head, word) = if let Some(quoted) = doc.strip_suffix('”') {
        let open = quoted.rfind('“')?;
        (&quoted[..open], &quoted[open + '“'.len_utf8()..])
    } else {
        let at = doc
            .char_indices()
            .rev()
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
            .map(|(i, c)| i + c.len_utf8())?;
        (&doc[..at], &doc[at..])
    };
    if word.is_empty() || !head.ends_with(char::is_whitespace) {
        return None;
    }
    let head = head.trim_end();
    (head.ends_with("always") || head.ends_with("must be")).then(|| word.to_string())
}

struct Enum {
    values: Vec<String>,
    members: Vec<String>,
    unknown: bool,
}

#[derive(Clone, Copy)]
enum Loc {
    Type(usize, usize),
    Method(usize, usize),
}

/// A method's parameter: its name, its afkd type, whether Telegram requires it.
type Param3 = (String, String, bool);

/// The key of a struct for one of several objects: the objects and the field or parameter.
type UnionKey = (Vec<String>, String);

/// What the rules give, to hold the manifest to.
struct Expected {
    /// Each struct with its fields' afkd types, in the page's order.
    structs: Vec<(String, Vec<(String, String)>)>,
    handle: Vec<(String, String)>,
    enums: BTreeMap<String, Vec<String>>,
    /// Each method with its parameters: name, afkd type, whether Telegram requires it.
    methods: Vec<(String, Vec<Param3>)>,
    /// What each method gives back, by its name: an afkd type, `None` for nothing, or why the
    /// rule cannot place it.
    returns: BTreeMap<String, Result<Option<String>, String>>,
}

fn objects(ty: &Ty) -> Vec<String> {
    match ty {
        Ty::List(inner) => objects(inner),
        Ty::Obj(name) => vec![name.clone()],
        Ty::Union(names, _) => names.clone(),
        _ => vec![],
    }
}

fn unions_of(ty: &Ty) -> Vec<(Vec<String>, String)> {
    match ty {
        Ty::List(inner) => unions_of(inner),
        Ty::Union(names, fname) => vec![(names.clone(), fname.clone())],
        _ => vec![],
    }
}

/// The one type two kinds' `fname` fields share.
fn merge_ty(a: &Ty, b: &Ty, fname: &str, owner: &str) -> Result<Ty, String> {
    if a == b {
        return Ok(a.clone());
    }
    match (a, b) {
        (Ty::List(x), Ty::List(y)) => Ok(Ty::List(Box::new(merge_ty(x, y, fname, owner)?))),
        (Ty::Obj(_) | Ty::Union(..), Ty::Obj(_) | Ty::Union(..)) => {
            let names: BTreeSet<String> = objects(a).into_iter().chain(objects(b)).collect();
            let names: Vec<String> = names.into_iter().collect();
            Ok(match names.len() {
                1 => Ty::Obj(names[0].clone()),
                _ => Ty::Union(names, fname.to_string()),
            })
        }
        (Ty::Str | Ty::Enum(_) | Ty::File, Ty::Str | Ty::Enum(_) | Ty::File) => Ok(Ty::Str),
        _ => Err(format!(
            "`{owner}.{fname}`: its kinds type it `{a:?}` and `{b:?}`"
        )),
    }
}

/// One field list holding every field of `lists`, optional where not every list has it.
fn merge_fields(owner: &str, lists: &[&Vec<Field>]) -> Result<Vec<Field>, String> {
    let mut order: Vec<String> = Vec::new();
    let mut seen: BTreeMap<String, Vec<&Field>> = BTreeMap::new();
    for fields in lists {
        for f in fields.iter() {
            if !seen.contains_key(&f.name) {
                order.push(f.name.clone());
            }
            seen.entry(f.name.clone()).or_default().push(f);
        }
    }
    let mut out = Vec::new();
    for name in order {
        let fs = &seen[&name];
        let mut ty = fs[0].ty.clone();
        for f in &fs[1..] {
            ty = merge_ty(&ty, &f.ty, &name, owner)?;
        }
        out.push(Field {
            name,
            ty,
            optional: fs.len() < lists.len() || fs.iter().any(|f| f.optional),
            doc: fs[0].doc.clone(),
        });
    }
    Ok(out)
}

/// The afkd type of a field of Telegram type `ty`.
fn afkd_type(
    ty: &Ty,
    optional: bool,
    fieldless: &BTreeSet<String>,
    unions: &BTreeMap<(Vec<String>, String), String>,
) -> String {
    fn base(
        ty: &Ty,
        fieldless: &BTreeSet<String>,
        unions: &BTreeMap<(Vec<String>, String), String>,
    ) -> String {
        match ty {
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Bool => "bool".into(),
            Ty::Str | Ty::File => "str".into(),
            Ty::Enum(name) => name.clone(),
            Ty::List(inner) => {
                format!(
                    "list[{}]",
                    base(inner, fieldless, unions).trim_end_matches('?')
                )
            }
            Ty::Union(names, fname) => unions[&(names.clone(), fname.clone())].clone(),
            Ty::Obj(name) if fieldless.contains(name) => "bool?".into(),
            Ty::Obj(name) => name.clone(),
        }
    }
    let text = base(ty, fieldless, unions);
    if text.ends_with('?') || !optional {
        text
    } else {
        text + "?"
    }
}

fn expected(page: &mut Page) -> Result<Expected, String> {
    let fieldless: BTreeSet<String> = page
        .types
        .iter()
        .filter(|t| t.fields.is_empty() && t.kinds.is_none())
        .map(|t| t.name.clone())
        .filter(|n| n != "InputFile" && n != "Update")
        .collect();
    let index: BTreeMap<String, usize> = page
        .types
        .iter()
        .enumerate()
        .map(|(i, t)| (t.name.clone(), i))
        .collect();

    // The kinds, and the fields each type of kinds tells them apart by.
    let mut kind_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &page.types {
        for kind in t.kinds.iter().flatten() {
            match index.get(kind) {
                Some(&k) if !page.types[k].fields.is_empty() => {}
                _ => {
                    return Err(format!(
                        "`{}` is one of `{kind}`, which has no fields",
                        t.name
                    ))
                }
            }
            kind_of
                .entry(kind.clone())
                .or_default()
                .push(t.name.clone());
        }
    }
    let mut discriminators: BTreeMap<String, Vec<(String, Vec<String>)>> = BTreeMap::new();
    for t in &page.types {
        let Some(kinds) = &t.kinds else { continue };
        let mut found = Vec::new();
        for f in &page.types[index[&kinds[0]]].fields {
            let words: Option<Vec<String>> = kinds
                .iter()
                .map(|kind| {
                    let other = page.types[index[kind]]
                        .fields
                        .iter()
                        .find(|g| g.name == f.name)?;
                    if other.ty == Ty::Str {
                        single_word(&other.doc)
                    } else {
                        None
                    }
                })
                .collect();
            if let Some(words) = words {
                let mut distinct: Vec<String> = Vec::new();
                for w in words {
                    if !distinct.contains(&w) {
                        distinct.push(w);
                    }
                }
                found.push((f.name.clone(), distinct));
            }
        }
        discriminators.insert(t.name.clone(), found);
    }

    // The fixed words.
    let mut enums: BTreeMap<String, Enum> = BTreeMap::new();
    fn add(
        enums: &mut BTreeMap<String, Enum>,
        name: &str,
        values: &[String],
    ) -> Result<Option<Ty>, String> {
        let Some(members) = members_of(values) else {
            return Ok(None);
        };
        if let Some(have) = enums.get(name) {
            if have.values != values {
                return Err(format!(
                    "two enums are named `{name}`: {:?} and {values:?}",
                    have.values
                ));
            }
        }
        enums.insert(
            name.to_string(),
            Enum {
                values: values.to_vec(),
                members,
                unknown: false,
            },
        );
        Ok(Some(Ty::Enum(name.to_string())))
    }
    for (parent, found) in &discriminators {
        for (fname, values) in found {
            add(&mut enums, &(parent.clone() + &camel(fname)), values)?;
        }
    }
    let update: Vec<String> = page.types[index["Update"]]
        .fields
        .iter()
        .filter(|f| f.name != "update_id")
        .map(|f| f.name.clone())
        .collect();
    let mut candidates: Vec<(String, Loc, Vec<String>)> = Vec::new();
    let mut holders: Vec<(String, Vec<String>, Vec<Loc>)> = Vec::new();
    for (ti, t) in page.types.iter().enumerate() {
        let locs = (0..t.fields.len()).map(|fi| Loc::Type(ti, fi)).collect();
        holders.push((
            t.name.clone(),
            kind_of.get(&t.name).cloned().unwrap_or_default(),
            locs,
        ));
    }
    for (mi, m) in page.methods.iter().enumerate() {
        let locs = (0..m.params.len()).map(|pi| Loc::Method(mi, pi)).collect();
        holders.push((m.name[..1].to_uppercase() + &m.name[1..], Vec::new(), locs));
    }
    let styles = page.styles.clone();
    for (owner, parents, locs) in &holders {
        let parent = parents
            .iter()
            .find(|p| owner.starts_with(p.as_str()))
            .or(parents.first());
        for &loc in locs {
            let f = field_mut(page, loc);
            let fname = f.name.clone();
            let parse_mode = fname == "parse_mode" || fname.ends_with("_parse_mode");
            if f.ty == Ty::Str
                && parent.is_some_and(|p| discriminators[p].iter().any(|(n, _)| *n == fname))
            {
                let name = parent.unwrap().clone() + &camel(&fname);
                if enums.contains_key(&name) {
                    f.ty = Ty::Enum(name);
                }
            } else if f.ty == Ty::Str && parse_mode {
                if let Some(ty) = add(&mut enums, "ParseMode", &styles)? {
                    f.ty = ty;
                }
            } else if f.ty == Ty::List(Box::new(Ty::Str)) && fname == "allowed_updates" {
                if let Some(ty) = add(&mut enums, "UpdateType", &update)? {
                    f.ty = Ty::List(Box::new(ty));
                }
            } else if f.ty == Ty::Str {
                if let Some(values) = listed_values(&f.doc) {
                    if members_of(&values).is_some() {
                        candidates.push((owner.clone(), loc, values));
                    }
                }
            }
        }
    }
    // A set of words is named for its type and field; where the same set recurs under one field it
    // is named for the field alone, but under `type`, `status` or `source` for the first type that
    // holds it, which every other holder shares.
    type Group = ((String, Vec<String>), Vec<(String, Loc)>, Vec<String>);
    let mut groups: Vec<Group> = Vec::new();
    for (owner, loc, values) in &candidates {
        let fname = field_mut(page, *loc).name.clone();
        let mut sorted = values.clone();
        sorted.sort();
        let key = (fname, sorted);
        match groups.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, holds, _)) => holds.push((owner.clone(), *loc)),
            None => groups.push((key, vec![(owner.clone(), *loc)], values.clone())),
        }
    }
    let named: BTreeSet<String> = groups
        .iter()
        .map(|((fname, _), holds, _)| holds[0].0.clone() + &camel(fname))
        .collect();
    for ((fname, _), holds, values) in &groups {
        let owner = &holds[0].0;
        let mut name = owner.clone() + &camel(fname);
        let alone = camel(fname);
        if holds.len() > 1
            && !["type", "status", "source"].contains(&fname.as_str())
            && !named.contains(&alone)
            && !enums.contains_key(&alone)
        {
            name = alone;
        }
        if let Some(ty) = add(&mut enums, &name, values)? {
            for (_, loc) in holds {
                field_mut(page, *loc).ty = ty.clone();
            }
        }
    }

    // The kinds: one struct of every kind's fields, the discriminator an enum of their words.
    for ti in 0..page.types.len() {
        let Some(kinds) = page.types[ti].kinds.clone() else {
            continue;
        };
        let name = page.types[ti].name.clone();
        let lists: Vec<&Vec<Field>> = kinds.iter().map(|k| &page.types[index[k]].fields).collect();
        let mut fields = merge_fields(&name, &lists)?;
        for f in &mut fields {
            let by_this = discriminators[&name].iter().any(|(n, _)| *n == f.name);
            let enum_name = name.clone() + &camel(&f.name);
            if by_this && enums.contains_key(&enum_name) {
                f.ty = Ty::Enum(enum_name);
            }
        }
        page.types[ti].fields = fields;
    }

    // A field or parameter of one of several objects is a struct of its own.
    let mut seen: Vec<(UnionKey, Vec<String>)> = Vec::new();
    let mut note = |ty: &Ty, owner: &str| {
        for key in unions_of(ty) {
            match seen.iter_mut().find(|(k, _)| *k == key) {
                Some((_, owners)) => {
                    if !owners.iter().any(|o| o == owner) {
                        owners.push(owner.to_string());
                    }
                }
                None => seen.push((key, vec![owner.to_string()])),
            }
        }
    };
    for t in page.types.iter().filter(|t| t.name != "Update") {
        for f in &t.fields {
            note(&f.ty, &t.name);
        }
    }
    for m in &page.methods {
        for f in &m.params {
            note(&f.ty, &(m.name[..1].to_uppercase() + &m.name[1..]));
        }
    }
    let mut union_names: BTreeMap<(Vec<String>, String), String> = BTreeMap::new();
    for ((members, fname), owners) in &seen {
        let name = if owners.len() > 1 {
            camel(fname)
        } else {
            owners[0].clone() + &camel(fname)
        };
        union_names.insert((members.clone(), fname.clone()), name);
    }
    let mut queue: Vec<(Vec<String>, String)> = union_names.keys().cloned().collect();
    queue.sort_by_key(|k| seen.iter().position(|(s, _)| s == k));
    let mut union_structs: Vec<(String, Vec<Field>)> = Vec::new();
    let mut at = 0;
    while at < queue.len() {
        let key = queue[at].clone();
        at += 1;
        let name = union_names[&key].clone();
        let mut lists: Vec<&Vec<Field>> = Vec::new();
        for member_name in &key.0 {
            match index.get(member_name) {
                Some(&i) if !page.types[i].fields.is_empty() => lists.push(&page.types[i].fields),
                _ => {
                    return Err(format!(
                        "`{name}` holds `{member_name}`, which has no fields"
                    ))
                }
            }
        }
        let fields = merge_fields(&name, &lists)?;
        for f in &fields {
            for ukey in unions_of(&f.ty) {
                if !union_names.contains_key(&ukey) {
                    union_names.insert(ukey.clone(), name.clone() + &camel(&ukey.1));
                    queue.push(ukey);
                }
            }
        }
        union_structs.push((name, fields));
    }

    // The structs: every type with fields or kinds but `Update` and the files, and the unions.
    let mut structs: Vec<(String, Vec<Field>)> = Vec::new();
    for t in &page.types {
        if t.name == "Update" || t.name == "InputFile" || fieldless.contains(&t.name) {
            continue;
        }
        structs.push((t.name.clone(), t.fields.clone()));
    }
    for (name, fields) in union_structs {
        if index.contains_key(&name) {
            return Err(format!(
                "the struct for one of several objects, `{name}`, is a Bot API type"
            ));
        }
        structs.push((name, fields));
    }
    let known: BTreeSet<String> = structs.iter().map(|(n, _)| n.clone()).collect();
    for (name, fields) in &structs {
        for f in fields {
            for obj in objects(&f.ty) {
                if !index.contains_key(&obj) {
                    return Err(format!(
                        "`{name}.{}` is typed `{obj}`, which the page lacks",
                        f.name
                    ));
                }
            }
        }
    }

    // An enum on a type reachable from `Update` or from a method's result has an `Unknown` member.
    let refs = |ty: &Ty| -> Vec<String> { refs_of(ty, &known, &union_names) };
    let mut roots: Vec<String> = Vec::new();
    for f in &page.types[index["Update"]].fields {
        roots.extend(refs(&f.ty));
    }
    for m in &page.methods {
        roots.extend(
            m.results
                .iter()
                .filter_map(|a| page.anchors.get(a).cloned()),
        );
    }
    let mut reached: BTreeSet<String> = BTreeSet::new();
    while let Some(name) = roots.pop() {
        if !known.contains(&name) || !reached.insert(name.clone()) {
            continue;
        }
        for f in &structs.iter().find(|(n, _)| *n == name).unwrap().1 {
            let ty = match &f.ty {
                Ty::List(inner) => inner,
                other => other,
            };
            if let Ty::Enum(e) = ty {
                enums.get_mut(e).unwrap().unknown = true;
            }
            roots.extend(refs(&f.ty));
        }
    }
    for e in enums.values_mut() {
        if e.unknown {
            e.members.push("Unknown".to_string());
        }
    }

    let show = |f: &Field| afkd_type(&f.ty, f.optional, &fieldless, &union_names);
    Ok(Expected {
        structs: structs
            .iter()
            .map(|(n, fs)| {
                (
                    n.clone(),
                    fs.iter().map(|f| (f.name.clone(), show(f))).collect(),
                )
            })
            .collect(),
        handle: page.types[index["Update"]]
            .fields
            .iter()
            .map(|f| (f.name.clone(), show(f)))
            .collect(),
        enums: enums.into_iter().map(|(n, e)| (n, e.members)).collect(),
        methods: page
            .methods
            .iter()
            .map(|m| {
                let params = m
                    .params
                    .iter()
                    .map(|p| {
                        (
                            afkd_param(&p.name).to_string(),
                            show(p).trim_end_matches('?').to_string(),
                            !p.optional,
                        )
                    })
                    .collect();
                (m.name.clone(), params)
            })
            .collect(),
        returns: page
            .methods
            .iter()
            .map(|m| (m.name.clone(), m.returns.clone()))
            .collect(),
    })
}

/// The name an action's parameter has in the manifest: Telegram's, but for the one afkd
/// reserves, `ok`, which is `is_ok`.
fn afkd_param(name: &str) -> &str {
    match name {
        "ok" => "is_ok",
        other => other,
    }
}

fn refs_of(
    ty: &Ty,
    known: &BTreeSet<String>,
    unions: &BTreeMap<(Vec<String>, String), String>,
) -> Vec<String> {
    match ty {
        Ty::List(inner) => refs_of(inner, known, unions),
        Ty::Obj(name) if known.contains(name) => vec![name.clone()],
        Ty::Union(names, fname) => vec![unions[&(names.clone(), fname.clone())].clone()],
        _ => vec![],
    }
}

fn field_mut(page: &mut Page, loc: Loc) -> &mut Field {
    match loc {
        Loc::Type(t, f) => &mut page.types[t].fields[f],
        Loc::Method(m, p) => &mut page.methods[m].params[p],
    }
}

// ---------------------------------------------------------------------------------------
// The manifest, by a scan of its lines
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct Param {
    name: String,
    ty: String,
    required: bool,
    named_only: bool,
}

#[derive(Default)]
struct Action {
    name: String,
    /// The action's `returns`, `None` for one that gives nothing.
    returns: Option<String>,
    params: Vec<Param>,
}

#[derive(Default)]
struct Manifest {
    structs: BTreeMap<String, Vec<(String, String)>>,
    handles: BTreeMap<String, Vec<(String, String)>>,
    enums: BTreeMap<String, Vec<String>>,
    actions: Vec<Action>,
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

fn read_manifest(source: &str) -> Manifest {
    #[derive(PartialEq, Clone, Copy)]
    enum At {
        Other,
        Struct,
        StructField,
        Handle,
        HandleField,
        Enum,
        Action,
        ActionParam,
    }
    let mut man = Manifest::default();
    let (mut at, mut sname, mut hname, mut ename) =
        (At::Other, String::new(), String::new(), String::new());
    for line in source.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            at = match header {
                "struct" => At::Struct,
                "struct.field" => At::StructField,
                "handle" => At::Handle,
                "handle.field" => At::HandleField,
                "enum" => At::Enum,
                "action" => At::Action,
                "action.param" => At::ActionParam,
                _ => At::Other,
            };
            match at {
                At::Action => man.actions.push(Action::default()),
                At::ActionParam => man
                    .actions
                    .last_mut()
                    .expect("an action")
                    .params
                    .push(Param::default()),
                _ => {}
            }
            continue;
        }
        if line.starts_with('[') {
            at = At::Other;
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        match (at, key) {
            (At::Struct, "name") => {
                sname = unquote(value);
                man.structs.entry(sname.clone()).or_default();
            }
            (At::StructField, "name") => man
                .structs
                .get_mut(&sname)
                .expect("a struct")
                .push((unquote(value), String::new())),
            (At::StructField, "type") => {
                man.structs.get_mut(&sname).unwrap().last_mut().unwrap().1 = unquote(value)
            }
            (At::Handle, "name") => {
                hname = unquote(value);
                man.handles.entry(hname.clone()).or_default();
            }
            (At::HandleField, "name") => man
                .handles
                .get_mut(&hname)
                .expect("a handle")
                .push((unquote(value), String::new())),
            (At::HandleField, "type") => {
                man.handles.get_mut(&hname).unwrap().last_mut().unwrap().1 = unquote(value)
            }
            (At::Enum, "name") => {
                ename = unquote(value);
                man.enums.entry(ename.clone()).or_default();
            }
            (At::Enum, "values") => {
                let list = value.trim().trim_start_matches('[').trim_end_matches(']');
                man.enums.insert(
                    ename.clone(),
                    list.split(',')
                        .map(unquote)
                        .filter(|v| !v.is_empty())
                        .collect(),
                );
            }
            (At::Action, "name") => man.actions.last_mut().unwrap().name = unquote(value),
            (At::Action, "returns") => {
                man.actions.last_mut().unwrap().returns = Some(unquote(value))
            }
            (At::ActionParam, k) => {
                let p = man.actions.last_mut().unwrap().params.last_mut().unwrap();
                match k {
                    "name" => p.name = unquote(value),
                    "type" => p.ty = unquote(value),
                    "required" => p.required = value.trim() == "true",
                    "named_only" => p.named_only = value.trim() == "true",
                    _ => {}
                }
            }
            _ => {}
        }
    }
    man
}

// ---------------------------------------------------------------------------------------
// What the manifest lacks
// ---------------------------------------------------------------------------------------

/// Every struct, field, field type, enum and member the manifest lacks or has otherwise.
fn types_differ(want: &Expected, man: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    let mut fields_differ =
        |owner: &str, want: &[(String, String)], have: Option<&Vec<(String, String)>>| {
            let Some(have) = have else {
                out.push(format!("`{owner}` is missing"));
                return;
            };
            for (name, ty) in want {
                match have.iter().find(|(n, _)| n == name) {
                    None => out.push(format!("`{owner}.{name}` is missing, want `{ty}`")),
                    Some((_, got)) if got != ty => {
                        out.push(format!("`{owner}.{name}` is `{got}`, want `{ty}`"))
                    }
                    Some(_) => {}
                }
            }
            for (name, _) in have {
                if !want.iter().any(|(n, _)| n == name) {
                    out.push(format!("`{owner}.{name}` is no field of Telegram's"));
                }
            }
        };
    for (name, fields) in &want.structs {
        fields_differ(name, fields, man.structs.get(name));
    }
    fields_differ("Update", &want.handle, man.handles.get("Update"));
    let names: BTreeSet<&String> = want.structs.iter().map(|(n, _)| n).collect();
    for name in man.structs.keys() {
        if !names.contains(name) && name != "Bot" {
            out.push(format!(
                "`{name}` is a struct the Bot API rules do not give"
            ));
        }
    }
    for (name, members) in &want.enums {
        let Some(have) = man.enums.get(name) else {
            out.push(format!("enum `{name}` is missing, want {members:?}"));
            continue;
        };
        for m in members {
            if !have.contains(m) {
                out.push(format!("enum `{name}` lacks the member `{m}`"));
            }
        }
        for m in have {
            if !members.contains(m) {
                out.push(format!(
                    "enum `{name}` has the member `{m}`, which Telegram's words do not give"
                ));
            }
        }
        if have != members
            && have.len() == members.len()
            && have.iter().all(|m| members.contains(m))
        {
            out.push(format!(
                "enum `{name}` has its members as {have:?}, want {members:?}"
            ));
        }
    }
    for name in man.enums.keys() {
        if !want.enums.contains_key(name) {
            out.push(format!(
                "enum `{name}` is one the Bot API rules do not give"
            ));
        }
    }
    out
}

/// The methods the manifest has as an action named for them in lower_snake that takes `bot` first,
/// with each of those's parameters against Telegram's, and the pending list against both.
fn methods_differ(want: &Expected, man: &Manifest, pending: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let names: BTreeSet<&str> = want.methods.iter().map(|(n, _)| n.as_str()).collect();
    for name in pending {
        if !names.contains(name) {
            out.push(format!("pending `{name}` is no method of the page"));
        }
    }
    for (method, params) in &want.methods {
        let action = lower_snake(method);
        let done = man.actions.iter().find(|a| {
            a.name == action
                && a.params
                    .first()
                    .is_some_and(|p| p.name == "bot" && p.ty == "Bot")
        });
        let is_pending = pending.contains(&method.as_str());
        match (done, is_pending) {
            (None, false) => out.push(format!(
                "method `{method}` is not in the pending list, and the manifest has no action `{action}` taking `bot`"
            )),
            (Some(_), true) => out.push(format!(
                "pending `{method}` is done: the manifest has the action `{action}` taking `bot`"
            )),
            (Some(action_), false) => {
                match &want.returns[method] {
                    Err(why) => out.push(format!("`{method}`'s result cannot be read: {why}")),
                    Ok(returns) if *returns != action_.returns => out.push(format!(
                        "`{action}` returns `{}`, Telegram's result is `{}`",
                        action_.returns.as_deref().unwrap_or("nothing"),
                        returns.as_deref().unwrap_or("nothing")
                    )),
                    Ok(_) => {}
                }
                for (pname, ty, required) in params {
                    match action_.params.iter().find(|p| p.name == *pname) {
                        None => out.push(format!("`{action}` lacks the parameter `{pname}`, want `{ty}`")),
                        Some(p) => {
                            let got = p.ty.trim_end_matches('?');
                            if got != ty {
                                out.push(format!("`{action}.{pname}` is `{}`, want `{ty}`", p.ty));
                            }
                            if p.required != *required {
                                out.push(format!("`{action}.{pname}` has required = {}, Telegram's is {required}", p.required));
                            }
                            if !p.named_only {
                                out.push(format!("`{action}.{pname}` is not named-only"));
                            }
                        }
                    }
                }
                for p in action_.params.iter().skip(1) {
                    if !params.iter().any(|(n, _, _)| *n == p.name) {
                        out.push(format!("`{action}.{}` is no parameter of `{method}`", p.name));
                    }
                }
            }
            (None, true) => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

fn pending() -> Vec<&'static str> {
    PENDING
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

fn expected_of_page() -> (Page, Expected) {
    let mut page = page();
    let want = expected(&mut page).unwrap_or_else(|e| panic!("the rules fail on the page: {e}"));
    (page, want)
}

#[test]
fn the_page_has_its_types_and_methods() {
    let page = page();
    assert!(page.methods.len() > 150, "the page's methods were not read");
    assert!(page.types.len() > 200, "the page's types were not read");
    assert_eq!(page.styles, ["MarkdownV2", "HTML", "Markdown"]);
}

#[test]
fn the_manifest_has_every_type_kind_field_and_enum_by_the_rules() {
    let (_, want) = expected_of_page();
    let missing = types_differ(&want, &read_manifest(MANIFEST));
    assert!(
        missing.is_empty(),
        "{} differences from the Bot API rules:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn the_rules_give_what_the_brief_names() {
    let (_, want) = expected_of_page();
    let field = |s: &str, f: &str| {
        want.structs
            .iter()
            .find(|(n, _)| n == s)
            .unwrap_or_else(|| panic!("no struct `{s}`"))
            .1
            .iter()
            .find(|(n, _)| n == f)
            .unwrap_or_else(|| panic!("no field `{s}.{f}`"))
            .1
            .clone()
    };
    // A plain InputFile is a path, held as a str: neither a struct nor `bool?`.
    assert_eq!(field("InputMediaVideo", "thumbnail"), "str?");
    assert_eq!(field("InputMediaPhoto", "media"), "str");
    assert_eq!(field("InputSticker", "sticker"), "str");
    assert!(!want.structs.iter().any(|(n, _)| n == "InputFile"));
    assert!(!want.structs.iter().any(|(n, _)| n == "ForumTopicClosed"));
    assert_eq!(field("Message", "forum_topic_closed"), "bool?");
    assert_eq!(field("Message", "reply_to_message"), "Message?");
    assert_eq!(field("Message", "chat"), "Chat");
    assert_eq!(field("OwnedGift", "gift"), "OwnedGiftGift");
    assert_eq!(field("ChatMember", "status"), "ChatMemberStatus");
    assert_eq!(
        field("ChatMemberAdministrator", "status"),
        "ChatMemberStatus"
    );
    assert_eq!(field("ChatBoostSource", "source"), "ChatBoostSourceSource");
    let handle = |f: &str| {
        want.handle
            .iter()
            .find(|(n, _)| n == f)
            .map(|(_, t)| t.clone())
    };
    assert_eq!(handle("update_id").as_deref(), Some("int"));
    assert_eq!(handle("message").as_deref(), Some("Message?"));
    assert_eq!(want.enums["ParseMode"], ["Markdown_V2", "Html", "Markdown"]);
    assert_eq!(
        want.enums["ChatType"],
        ["Private", "Group", "Supergroup", "Channel", "Unknown"]
    );
    assert!(want.enums["UpdateType"].contains(&"Edited_Message".to_string()));
    assert!(want.enums["MessageEntityType"].contains(&"Bot_Command".to_string()));
    assert!(!want.enums.contains_key("InputFile"));
    // The editing, deleting and answering actions, by their shapes.
    let man = read_manifest(MANIFEST);
    let action = |name: &str| {
        man.actions
            .iter()
            .find(|a| a.name == name)
            .unwrap_or_else(|| panic!("no action `{name}`"))
    };
    let param = |name: &str, p: &str| {
        action(name)
            .params
            .iter()
            .find(|q| q.name == p)
            .unwrap_or_else(|| panic!("no parameter `{name}.{p}`"))
    };
    assert_eq!(param("edit_message_media", "media").ty, "InputMedia");
    assert!(param("edit_message_media", "media").required);
    assert_eq!(param("delete_messages", "message_ids").ty, "list[int]");
    assert_eq!(
        param("answer_guest_query", "result").ty,
        "InlineQueryResult"
    );
    assert_eq!(
        param("edit_ephemeral_message_text", "receiver_user_id").ty,
        "int"
    );
    assert_eq!(
        action("edit_message_reply_markup").returns.as_deref(),
        Some("Message?")
    );
    assert_eq!(
        action("edit_message_checklist").returns.as_deref(),
        Some("Message")
    );
    assert_eq!(action("stop_poll").returns.as_deref(), Some("Poll"));
    assert_eq!(
        action("answer_guest_query").returns.as_deref(),
        Some("SentGuestMessage")
    );
    assert_eq!(action("answer_callback_query").returns, None);
    assert_eq!(action("delete_ephemeral_message").returns, None);
}

#[test]
fn bot_is_a_struct_of_a_secret_token_and_a_base_url() {
    let man = read_manifest(MANIFEST);
    assert_eq!(
        man.structs["Bot"],
        [
            ("token".into(), "str".into()),
            ("base_url".into(), "str".into())
        ]
    );
    assert!(MANIFEST.contains("secret = true"));
    assert!(MANIFEST.contains("default = \"https://api.telegram.org\""));
}

#[test]
fn a_method_is_done_only_as_an_action_named_for_it_taking_bot_and_is_pending_until_then() {
    let (_, want) = expected_of_page();
    let pending = pending();
    let man = read_manifest(MANIFEST);
    let missing = methods_differ(&want, &man, &pending);
    assert!(
        missing.is_empty(),
        "{} methods differ from the Bot API:\n{}",
        missing.len(),
        missing.join("\n")
    );
    // The page's methods are listed in its order.
    let all: Vec<&str> = want.methods.iter().map(|(n, _)| n.as_str()).collect();
    let owed: Vec<&str> = all
        .iter()
        .copied()
        .filter(|m| pending.contains(m))
        .collect();
    assert_eq!(
        pending, owed,
        "bot-api-pending.txt lists the methods in the page's order, once"
    );
}

#[test]
fn the_pending_list_checks_catch_a_done_method_and_one_that_is_not() {
    let (_, want) = expected_of_page();
    let get_me = "[[action]]\nname = \"get_me\"\nreturns = \"BotFullInfo\"\n\n  [[action.param]]\n  name = \"bot\"\n  type = \"Bot\"\n  required = true\n";
    let man = read_manifest(get_me);
    let all: Vec<&str> = want.methods.iter().map(|(n, _)| n.as_str()).collect();
    // `get_me` takes `bot` and is not listed: done.
    let rest: Vec<&str> = all.iter().copied().filter(|m| *m != "getMe").collect();
    assert!(methods_differ(&want, &man, &rest).is_empty());
    // Listed too: the list is stale.
    let stale = methods_differ(&want, &man, &all);
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].contains("`getMe` is done"));
    // Without `bot` it is no action for the method, so it is not done.
    let man = read_manifest("[[action]]\nname = \"get_me\"\n");
    let lacks = methods_differ(&want, &man, &rest);
    assert_eq!(lacks.len(), 1, "{lacks:?}");
    assert!(lacks[0].contains("`getMe` is not in the pending list"));
    // A pending name the page lacks.
    let mut unknown = all.clone();
    unknown.push("getNothing");
    assert!(methods_differ(&want, &read_manifest(""), &unknown)
        .iter()
        .any(|l| l.contains("`getNothing` is no method of the page")));
    // A parameter Telegram's does not have, and one it types otherwise.
    let man = read_manifest(&format!(
        "{get_me}\n  [[action.param]]\n  name = \"chat_id\"\n  type = \"int\"\n  named_only = true\n"
    ));
    let extra = methods_differ(&want, &man, &rest);
    assert!(
        extra
            .iter()
            .any(|l| l.contains("`get_me.chat_id` is no parameter of `getMe`")),
        "{extra:?}"
    );
    // A result that is not Telegram's, and one the action leaves out.
    for (action, found) in [
        (
            get_me.replace("BotFullInfo", "User"),
            "`get_me` returns `User`, Telegram's result is `BotFullInfo`",
        ),
        (
            get_me.replace("returns = \"BotFullInfo\"\n", ""),
            "`get_me` returns `nothing`, Telegram's result is `BotFullInfo`",
        ),
    ] {
        let wrong = methods_differ(&want, &read_manifest(&action), &rest);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].contains(found), "{wrong:?}");
    }
}

/// The result of a method is read from its sentences by the rule: an object is its type,
/// `Array of X` a list, only `True` nothing, and an object or `True` is optional.
#[test]
fn a_methods_result_is_read_from_its_sentences() {
    let (_, want) = expected_of_page();
    let returns = |method: &str| want.returns[method].clone().unwrap();
    assert_eq!(returns("getMe").as_deref(), Some("BotFullInfo"));
    assert_eq!(returns("getUpdates").as_deref(), Some("list[Update]"));
    assert_eq!(returns("sendMessage").as_deref(), Some("Message"));
    assert_eq!(returns("getFile").as_deref(), Some("File"));
    assert_eq!(returns("getWebhookInfo").as_deref(), Some("WebhookInfo"));
    assert_eq!(returns("editMessageText").as_deref(), Some("Message?"));
    assert_eq!(returns("forwardMessage").as_deref(), Some("Message"));
    assert_eq!(returns("copyMessage").as_deref(), Some("MessageId"));
    assert_eq!(
        returns("forwardMessages").as_deref(),
        Some("list[MessageId]")
    );
    assert_eq!(returns("copyMessages").as_deref(), Some("list[MessageId]"));
    assert_eq!(returns("sendMediaGroup").as_deref(), Some("list[Message]"));
    assert_eq!(returns("sendPaidMedia").as_deref(), Some("Message"));
    assert_eq!(returns("sendPoll").as_deref(), Some("Message"));
    assert_eq!(
        returns("getUserProfilePhotos").as_deref(),
        Some("UserProfilePhotos")
    );
    assert_eq!(
        returns("getUserProfileAudios").as_deref(),
        Some("UserProfileAudios")
    );
    // A result Telegram writes as `String` is a `str`.
    assert_eq!(returns("exportChatInviteLink").as_deref(), Some("str"));
    for link in [
        "createChatInviteLink",
        "editChatInviteLink",
        "createChatSubscriptionInviteLink",
        "editChatSubscriptionInviteLink",
        "revokeChatInviteLink",
    ] {
        assert_eq!(returns(link).as_deref(), Some("ChatInviteLink"), "{link}");
    }
    // A result Telegram writes as `Integer` is an `int`, the other chat reads give their objects.
    assert_eq!(returns("getChatMemberCount").as_deref(), Some("int"));
    for (method, result) in [
        ("getChat", "ChatFullInfo"),
        ("getChatAdministrators", "list[ChatMember]"),
        ("getChatMember", "ChatMember"),
        ("getUserPersonalChatMessages", "list[Message]"),
        ("getForumTopicIconStickers", "list[Sticker]"),
        ("createForumTopic", "ForumTopic"),
        ("getChatShareThemeBackdrops", "ChatShareThemeBackdrops"),
        ("getUserChatBoosts", "UserChatBoosts"),
    ] {
        assert_eq!(returns(method).as_deref(), Some(result), "{method}");
    }
    // The bot's own settings: a token is a `str`, the commands a list, and each getter its
    // object; the setters, verification and the rest give `True`, so nothing.
    for token in ["getManagedBotToken", "replaceManagedBotToken"] {
        assert_eq!(returns(token).as_deref(), Some("str"), "{token}");
    }
    assert_eq!(
        returns("getMyCommands").as_deref(),
        Some("list[BotCommand]")
    );
    for (method, result) in [
        ("getMyName", "BotName"),
        ("getMyDescription", "BotDescription"),
        ("getMyShortDescription", "BotShortDescription"),
        ("getChatMenuButton", "MenuButton"),
        ("getMyDefaultAdministratorRights", "ChatAdministratorRights"),
        ("getManagedBotAccessSettings", "BotAccessSettings"),
    ] {
        assert_eq!(returns(method).as_deref(), Some(result), "{method}");
    }
    for nothing in [
        "setManagedBotAccessSettings",
        "setMySettings",
        "setMyCommands",
        "deleteMyCommands",
        "setMyName",
        "setMyDescription",
        "setMyShortDescription",
        "setMyProfilePhoto",
        "removeMyProfilePhoto",
        "setChatMenuButton",
        "setMyDefaultAdministratorRights",
        "verifyUser",
        "verifyChat",
        "removeUserVerification",
        "removeChatVerification",
    ] {
        assert_eq!(returns(nothing), None, "{nothing}");
    }
    // Stickers, inline mode and web apps: a sticker sent is a `Message`, the reads and the
    // prepared things give their objects; the sets' edits and the answers give `True`.
    for (method, result) in [
        ("sendSticker", "Message"),
        ("getStickerSet", "StickerSet"),
        ("getCustomEmojiStickers", "list[Sticker]"),
        ("uploadStickerFile", "File"),
        ("answerWebAppQuery", "SentWebAppMessage"),
        ("savePreparedInlineMessage", "PreparedInlineMessage"),
        ("savePreparedKeyboardButton", "PreparedKeyboardButton"),
    ] {
        assert_eq!(returns(method).as_deref(), Some(result), "{method}");
    }
    for nothing in [
        "createNewStickerSet",
        "addStickerToSet",
        "setStickerPositionInSet",
        "deleteStickerFromSet",
        "replaceStickerInSet",
        "setStickerEmojiList",
        "setStickerKeywords",
        "setStickerMaskPosition",
        "setStickerSetTitle",
        "setStickerSetThumbnail",
        "setCustomEmojiStickerSetThumbnail",
        "deleteStickerSet",
        "answerInlineQuery",
    ] {
        assert_eq!(returns(nothing), None, "{nothing}");
    }
    // Payments, Telegram Stars and gifts: an invoice sent is a `Message`, its link a string, the
    // reads give their objects; the answers, refunds and gift moves give `True`.
    for (method, result) in [
        ("sendInvoice", "Message"),
        ("createInvoiceLink", "str"),
        ("getMyStarBalance", "StarAmount"),
        ("getStarTransactions", "StarTransactions"),
        ("getAvailableGifts", "Gifts"),
        ("getUserGifts", "OwnedGifts"),
        ("getChatGifts", "OwnedGifts"),
        ("getUniqueGift", "UniqueGift"),
    ] {
        assert_eq!(returns(method).as_deref(), Some(result), "{method}");
    }
    for nothing in [
        "answerShippingQuery",
        "answerPreCheckoutQuery",
        "refundStarPayment",
        "editUserStarSubscription",
        "sendGift",
        "giftPremiumSubscription",
        "convertGiftToStars",
        "upgradeGift",
        "transferGift",
    ] {
        assert_eq!(returns(nothing), None, "{nothing}");
    }
    // Business accounts and stories: the reads give their objects, a story posted, reposted or
    // edited is a `Story`; the rest give `True`.
    for (method, result) in [
        ("getBusinessConnection", "BusinessConnection"),
        ("getBusinessAccountStarBalance", "StarAmount"),
        ("getBusinessAccountGifts", "OwnedGifts"),
        ("postStory", "Story"),
        ("repostStory", "Story"),
        ("editStory", "Story"),
    ] {
        assert_eq!(returns(method).as_deref(), Some(result), "{method}");
    }
    for nothing in [
        "readBusinessMessage",
        "deleteBusinessMessages",
        "setBusinessAccountName",
        "setBusinessAccountUsername",
        "setBusinessAccountBio",
        "setBusinessAccountProfilePhoto",
        "removeBusinessAccountProfilePhoto",
        "setBusinessAccountGiftSettings",
        "transferBusinessAccountStars",
        "deleteBusinessAccountGift",
        "deleteStory",
    ] {
        assert_eq!(returns(nothing), None, "{nothing}");
    }
    for nothing in [
        "setChatPhoto",
        "pinChatMessage",
        "leaveChat",
        "editForumTopic",
        "banChatMember",
        "answerChatJoinRequestQuery",
        "logOut",
        "close",
        "setWebhook",
        "deleteWebhook",
        "deleteMessage",
        "sendMessageDraft",
        "sendChatAction",
        "setUserEmojiStatus",
    ] {
        assert_eq!(returns(nothing), None, "{nothing}");
    }
}

#[test]
fn the_pending_names_are_one_per_line() {
    for line in PENDING.lines() {
        assert!(
            !line.is_empty() && line.chars().all(|c| c.is_ascii_alphanumeric()),
            "`{line}` is no method name"
        );
    }
}

#[test]
fn the_generator_finds_its_outputs_as_the_page_gives_them() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = match Command::new("python3")
        .current_dir(&root)
        .args(["-I", "tools/@afkd/telegram/gen-bot-api.py", "--check"])
        .output()
    {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIPPED: python3 is not installed, so the generator's --check did not run");
            return;
        }
        Err(e) => panic!("python3 did not start: {e}"),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
