//! The plugin covers the kept Bot API page whole, and says which of it it does not act on yet.
//!
//! The page is `bot-api/bot-api-10.5.html`, read here by a scan of its own, apart from the
//! generator's: so a type the generator forgot, and one it was told to drop, both show.
//!
//! - **Every type** the page gives fields, or kinds, is a struct of the manifest by Telegram's
//!   name (`Update` is the handle); a type with neither is no struct.
//! - **Every method** is one the plugin's code calls, or a line of `bot-api/bot-api-pending.txt`,
//!   which holds exactly the methods it does not call yet, in the page's order.
//! - **The generator** finds its two outputs, the manifest block and `src/bot_api.json`, as the
//!   page gives them.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

const PAGE: &str = include_str!("../bot-api/bot-api-10.5.html");
const PENDING: &str = include_str!("../bot-api/bot-api-pending.txt");
const MANIFEST: &str = include_str!("../afkd-plugin.toml");
/// The code that calls Telegram: every method it names is one it makes.
const CALLERS: [&str; 3] = [
    include_str!("../src/botapi.rs"),
    include_str!("../src/client.rs"),
    include_str!("../src/action.rs"),
];

/// One `<h4>` section of the page from "Getting updates" on.
struct Section {
    name: String,
    /// Whether it has a table of fields or parameters.
    table: bool,
    /// Whether it lists the kinds it is one of, as links.
    kinds: bool,
}

/// The sections of the page that are one word, which are the types and the methods; the rest
/// are prose ("Formatting options", "Sending files").
fn sections() -> Vec<Section> {
    let from = PAGE
        .find("name=\"getting-updates\"")
        .expect("the page has a Getting updates section");
    let mut out = Vec::new();
    // Each heading opens a chunk that runs to the next heading of any level.
    let mut chunks = PAGE[from..].split("<h");
    chunks.next();
    for chunk in chunks {
        let Some(rest) = chunk.strip_prefix('4') else {
            continue;
        };
        let (heading, body) = rest.split_once("</h4>").expect("a heading closes");
        let name = heading.rsplit("</a>").next().unwrap_or_default().trim();
        // The page's closing rule ends the last section.
        let body = body.split("<hr").next().unwrap_or_default();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        out.push(Section {
            name: name.to_string(),
            table: body.contains("<table"),
            kinds: body
                .split("<li>")
                .skip(1)
                .any(|item| item.trim_start().starts_with("<a href=\"#")),
        });
    }
    out
}

/// The names the manifest declares as `[[struct]]` or `[[handle]]`.
fn manifest_structs() -> BTreeSet<String> {
    let mut header = "";
    let mut out = BTreeSet::new();
    for line in MANIFEST.lines().map(str::trim) {
        if let Some(h) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            header = h;
        } else if let Some(name) = line.strip_prefix("name = ") {
            if matches!(header, "struct" | "handle") {
                out.insert(name.trim_matches('"').to_string());
            }
        }
    }
    out
}

#[test]
fn the_page_has_its_types_and_methods() {
    let all = sections();
    let methods = all
        .iter()
        .filter(|s| s.name.starts_with(|c: char| c.is_lowercase()));
    let types = all
        .iter()
        .filter(|s| s.name.starts_with(|c: char| c.is_uppercase()));
    assert!(methods.count() > 150, "the page's methods were not read");
    assert!(types.count() > 200, "the page's types were not read");
}

#[test]
fn every_type_the_page_gives_fields_or_kinds_is_a_struct() {
    let structs = manifest_structs();
    let mut missing = Vec::new();
    let mut extra = Vec::new();
    for ty in sections()
        .into_iter()
        .filter(|s| s.name.starts_with(|c: char| c.is_uppercase()))
    {
        let declared = structs.contains(&ty.name);
        match (ty.table || ty.kinds, declared) {
            (true, false) => missing.push(ty.name),
            (false, true) => extra.push(ty.name),
            _ => {}
        }
    }
    assert!(missing.is_empty(), "types the manifest lacks: {missing:?}");
    assert!(
        extra.is_empty(),
        "structs of types with no fields: {extra:?}"
    );
}

#[test]
fn the_pending_methods_are_exactly_the_ones_the_plugin_does_not_call() {
    let methods: Vec<String> = sections()
        .into_iter()
        .map(|s| s.name)
        .filter(|name| name.starts_with(|c: char| c.is_lowercase()))
        .collect();
    let called = |method: &String| {
        let quoted = format!("\"{method}\"");
        CALLERS.iter().any(|source| source.contains(&quoted))
    };
    let pending: Vec<&str> = PENDING.lines().collect();
    let owed: Vec<&str> = methods
        .iter()
        .filter(|m| !called(m))
        .map(String::as_str)
        .collect();
    assert_eq!(
        pending, owed,
        "bot-api-pending.txt lists the page's methods the plugin does not call, in the page's order"
    );
    // A call made for a method the page does not have is a misspelling.
    for source in CALLERS {
        for word in source.split('"').skip(1).step_by(2) {
            let looks_like_method = word.len() > 3
                && word.starts_with(|c: char| c.is_ascii_lowercase())
                && word.chars().all(|c| c.is_ascii_alphabetic())
                && word.chars().any(|c| c.is_ascii_uppercase())
                && ["send", "get", "set", "edit", "delete", "answer"]
                    .iter()
                    .any(|verb| word.starts_with(verb));
            assert!(
                !looks_like_method || methods.iter().any(|m| m == word),
                "`{word}` is called, and the page has no such method"
            );
        }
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
        // No Python here: the drift gate, which has it, runs this again.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => panic!("python3 did not start: {e}"),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
