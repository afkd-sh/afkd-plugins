//! Jira's rich text, the Atlassian Document Format, to and from plain text.
//!
//! What afkd writes is turned into paragraphs, hard breaks and fenced code, and everything
//! else stays literal text nodes, so a claim marker is never read as a link or a format.
//! What a person wrote is read back as the Markdown-like text an agent can follow; a node
//! this module does not know is read for the text inside it.

use serde_json::{json, Value};

use crate::rfc3339;

/// A date node's timestamp of this size or more counts milliseconds, and a smaller one
/// seconds: Jira's editor writes the first and Atlassian's example is the second. So far
/// from 1970 as this, seconds are past the year 5000; nearer, milliseconds are before 1974.
const MILLISECONDS_FROM: u64 = 100_000_000_000;

/// The nodes that sit inside a line, so their parent's text is theirs run together.
const INLINE: &[&str] = &[
    "text",
    "hardBreak",
    "mention",
    "emoji",
    "inlineCard",
    "status",
    "date",
    "inlineExtension",
    "mediaInline",
    "placeholder",
];

/// The document that says `text`.
pub(crate) fn to_doc(text: &str) -> Value {
    let text = text.replace("\r\n", "\n");
    let mut blocks = Vec::new();
    let mut paragraph = Vec::new();
    let mut lines = text.split('\n');
    while let Some(line) = lines.next() {
        if let Some((fence, language)) = opening_fence(line) {
            end_paragraph(&mut blocks, &mut paragraph);
            let code: Vec<&str> = lines
                .by_ref()
                .take_while(|line| !closes_fence(line, fence))
                .collect();
            blocks.push(code_block(language, &code.join("\n")));
        } else if line.trim().is_empty() {
            end_paragraph(&mut blocks, &mut paragraph);
        } else {
            paragraph.push(line);
        }
    }
    end_paragraph(&mut blocks, &mut paragraph);
    json!({ "type": "doc", "version": 1, "content": blocks })
}

/// The length of the backtick fence `line` opens and the language it names, if it opens one.
fn opening_fence(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_start();
    let language = line.trim_start_matches('`');
    let ticks = line.len() - language.len();
    (ticks >= 3 && !language.contains('`')).then(|| (ticks, language.trim()))
}

/// Whether `line` closes a fence of `fence` backticks.
fn closes_fence(line: &str, fence: usize) -> bool {
    let line = line.trim();
    line.len() >= fence && line.chars().all(|c| c == '`')
}

/// Add the paragraph `lines` holds to `blocks`, a hard break between each two, and empty
/// `lines`.
fn end_paragraph(blocks: &mut Vec<Value>, lines: &mut Vec<&str>) {
    if lines.is_empty() {
        return;
    }
    let mut content = Vec::new();
    for line in lines.drain(..) {
        if !content.is_empty() {
            content.push(json!({ "type": "hardBreak" }));
        }
        content.push(json!({ "type": "text", "text": line }));
    }
    blocks.push(json!({ "type": "paragraph", "content": content }));
}

/// A code block of `code` in `language`, which may be `""`.
fn code_block(language: &str, code: &str) -> Value {
    let mut block = json!({ "type": "codeBlock" });
    if !language.is_empty() {
        block["attrs"] = json!({ "language": language });
    }
    // ADF takes no empty text node.
    if !code.is_empty() {
        block["content"] = json!([{ "type": "text", "text": code }]);
    }
    block
}

/// The text the document `doc` says: `""` for `null` or an empty one.
pub(crate) fn to_text(doc: &Value) -> String {
    render(doc)
}

/// The nodes inside `node`.
fn children(node: &Value) -> &[Value] {
    node["content"].as_array().map_or(&[], Vec::as_slice)
}

/// The text attribute `name` of `node`, `""` when it has none.
fn attr<'a>(node: &'a Value, name: &str) -> &'a str {
    node["attrs"][name].as_str().unwrap_or_default()
}

/// The text of one node and what is inside it.
fn render(node: &Value) -> String {
    match node["type"].as_str().unwrap_or_default() {
        "doc" => joined(node, "\n\n"),
        "text" => marked_text(node),
        "hardBreak" => "\n".to_string(),
        "paragraph" => inline(node),
        "heading" => {
            let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6);
            format!("{} {}", "#".repeat(level as usize), inline(node))
        }
        "codeBlock" => fenced(attr(node, "language"), &inline(node)),
        "blockquote" => joined(node, "\n\n")
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
        "rule" => "---".to_string(),
        "bulletList" => list(node, |_| "- ".to_string()),
        "orderedList" => {
            let first = node["attrs"]["order"].as_u64().unwrap_or(1);
            list(node, |at| format!("{}. ", first.saturating_add(at)))
        }
        "table" => joined(node, "\n"),
        "tableRow" => {
            let cells: Vec<String> = children(node)
                .iter()
                .map(|cell| joined(cell, " ").replace('\n', " "))
                .collect();
            format!("| {} |", cells.join(" | "))
        }
        "mention" => match attr(node, "text") {
            "" => format!("@{}", attr(node, "id")),
            name => name.to_string(),
        },
        "emoji" => match attr(node, "text") {
            "" => attr(node, "shortName").to_string(),
            emoji => emoji.to_string(),
        },
        "inlineCard" | "blockCard" | "embedCard" => attr(node, "url").to_string(),
        "date" => date(attr(node, "timestamp")),
        "taskList" => task_list(node),
        "taskItem" => task_item(node, &inline(node)),
        // The same task, holding blocks where a `taskItem` holds a line.
        "blockTaskItem" => task_item(node, &joined(node, "\n")),
        "expand" | "nestedExpand" => expand(node),
        _ => unknown(node),
    }
}

/// `code` in a backtick fence naming `language`, the two fences alone when there is no code.
/// The fence is longer than any run of backticks in the code, so none of them closes it.
fn fenced(language: &str, code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    if code.is_empty() {
        format!("{fence}{language}\n{fence}")
    } else {
        format!("{fence}{language}\n{code}\n{fence}")
    }
}

/// The day a date node's `timestamp` falls on, or the timestamp as written when it is not a
/// number.
fn date(timestamp: &str) -> String {
    match timestamp.parse::<i64>() {
        Ok(at) if at.unsigned_abs() >= MILLISECONDS_FROM => rfc3339::date(at.div_euclid(1000)),
        Ok(seconds) => rfc3339::date(seconds),
        Err(_) => timestamp.to_string(),
    }
}

/// The items of the task list `node`, a list nested among them indented.
fn task_list(node: &Value) -> String {
    let items = children(node).iter().map(|item| {
        let said = render(item);
        if item["type"] == "taskList" {
            format!("  {}", said.replace('\n', "\n  "))
        } else {
            said
        }
    });
    items.collect::<Vec<_>>().join("\n")
}

/// The text `said` of the task `node` behind a box, ticked when the task is done, the rest
/// of its lines indented.
fn task_item(node: &Value, said: &str) -> String {
    let tick = if attr(node, "state") == "DONE" {
        'x'
    } else {
        ' '
    };
    format!("- [{tick}] {}", said.replace('\n', "\n  "))
}

/// The title of the expand `node`, when it has one, on a line before what is inside it.
fn expand(node: &Value) -> String {
    let lines = [attr(node, "title").to_string(), unknown(node)];
    let said: Vec<String> = lines.into_iter().filter(|line| !line.is_empty()).collect();
    said.join("\n")
}

/// The inline nodes of `node`, run together.
fn inline(node: &Value) -> String {
    children(node).iter().map(render).collect()
}

/// The text of each node inside `node` that has any, with `between` between them.
fn joined(node: &Value, between: &str) -> String {
    children(node)
        .iter()
        .map(render)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(between)
}

/// A node this module has no form for: the text inside it, or its `text` attribute when
/// nothing is.
fn unknown(node: &Value) -> String {
    let inner = children(node);
    if inner.is_empty() {
        attr(node, "text").to_string()
    } else if inner
        .iter()
        .all(|child| INLINE.contains(&child["type"].as_str().unwrap_or_default()))
    {
        inline(node)
    } else {
        joined(node, "\n")
    }
}

/// The items of the list `node`, each behind the marker `marker` gives its place, the rest
/// of an item's lines indented under it.
fn list(node: &Value, marker: impl Fn(u64) -> String) -> String {
    let items = children(node).iter().zip(0..).map(|(item, at)| {
        let marker = marker(at);
        let indent = format!("\n{}", " ".repeat(marker.len()));
        format!("{marker}{}", render(item).replace('\n', &indent))
    });
    items.collect::<Vec<_>>().join("\n")
}

/// A text node's text, a code mark as backticks, a strike mark as `~~`, so what was taken
/// back does not read as still said, and a link to elsewhere with its address.
fn marked_text(node: &Value) -> String {
    let text = node["text"].as_str().unwrap_or_default();
    let marks = node["marks"].as_array().map_or(&[][..], Vec::as_slice);
    let mark = |kind: &str| marks.iter().find(|mark| mark["type"] == kind);
    let mut said = text.to_string();
    if mark("code").is_some() {
        said = format!("`{said}`");
    }
    if mark("strike").is_some() {
        said = format!("~~{said}~~");
    }
    match mark("link").map(|link| attr(link, "href")) {
        Some(href) if !href.is_empty() && href != text => format!("{said} ({href})"),
        _ => said,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(content: Value) -> Value {
        json!({ "type": "doc", "version": 1, "content": content })
    }

    fn paragraph(content: Value) -> Value {
        json!({ "type": "paragraph", "content": content })
    }

    fn text(text: &str) -> Value {
        json!({ "type": "text", "text": text })
    }

    /// A claim marker is one literal text node, with no mark to read it as a link by.
    #[test]
    fn a_marker_is_one_literal_text_node() {
        let marker = "[afkd-claim] owner=afkd-4242";
        assert_eq!(
            to_doc(marker),
            doc(json!([paragraph(json!([text(marker)]))]))
        );
    }

    /// Paragraphs, hard breaks, fenced code, wide text and what only looks like Markdown all
    /// read back as written.
    #[test]
    fn written_text_reads_back_as_written() {
        for written in [
            "[afkd-claim] owner=afkd-4242",
            "監視 🚨 [a](https://x.example) **not bold** # not a heading",
            "first\nsecond\n\nthird",
            "before\n\n```rust\nfn main() {}\n\n// two\n```\n\nafter",
            "```\n```",
            "````md\n```\ncode\n```\n````",
            "  indented",
        ] {
            assert_eq!(to_text(&to_doc(written)), written, "{written:?}");
        }
        assert_eq!(to_text(&to_doc("a\r\nb\r\n\r\n\r\nc\n")), "a\nb\n\nc");
        assert_eq!(to_text(&to_doc("```sh\nls")), "```sh\nls\n```", "unclosed");
        assert_eq!(
            to_doc("```inline``` here"),
            doc(json!([paragraph(json!([text("```inline``` here")]))]))
        );
    }

    /// No text is a document with nothing in it, and `null` or an empty document is no text.
    #[test]
    fn an_empty_document_is_no_text() {
        assert_eq!(to_doc(""), doc(json!([])));
        assert_eq!(to_doc(" \n\n"), doc(json!([])));
        for empty in [json!(null), json!({ "type": "doc" }), doc(json!([]))] {
            assert_eq!(to_text(&empty), "", "{empty}");
        }
    }

    /// What a person writes in Jira's editor reads as headings, lists, code, mentions, links
    /// and tables.
    #[test]
    fn a_written_document_reads_as_markdown() {
        let item = |content: Value| json!({ "type": "listItem", "content": content });
        let cell = |kind: &str, said: &str| json!({ "type": kind, "content": [paragraph(json!([text(said)]))] });
        let written = doc(json!([
            { "type": "heading", "attrs": { "level": 2 }, "content": [text("Plan")] },
            { "type": "bulletList", "content": [
                item(json!([paragraph(json!([text("one")])),
                            { "type": "orderedList", "attrs": { "order": 3 },
                              "content": [item(json!([paragraph(json!([text("deep")]))]))] }])),
                item(json!([paragraph(json!([text("two")]))])),
            ] },
            paragraph(json!([
                { "type": "mention", "attrs": { "id": "5b10", "text": "@Ada" } },
                text(" see "),
                { "type": "text", "text": "the doc",
                  "marks": [{ "type": "link", "attrs": { "href": "https://x.example/d" } }] },
                text(" and "),
                { "type": "text", "text": "ls", "marks": [{ "type": "code" }] },
                { "type": "hardBreak" },
                { "type": "inlineCard", "attrs": { "url": "https://x.example/c" } },
                { "type": "emoji", "attrs": { "shortName": ":smile:", "text": "😄" } },
                { "type": "mention", "attrs": { "id": "5b11" } },
            ])),
            { "type": "codeBlock", "attrs": { "language": "sh" }, "content": [text("ls -l")] },
            { "type": "blockquote", "content": [paragraph(json!([text("quoted")]))] },
            { "type": "rule" },
            { "type": "table", "content": [
                { "type": "tableRow", "content": [cell("tableHeader", "k"), cell("tableHeader", "v")] },
                { "type": "tableRow", "content": [cell("tableCell", "a"), cell("tableCell", "1")] },
            ] },
        ]));
        assert_eq!(
            to_text(&written),
            "## Plan\n\n- one\n  3. deep\n- two\n\n\
             @Ada see the doc (https://x.example/d) and `ls`\n\
             https://x.example/c😄@5b11\n\n\
             ```sh\nls -l\n```\n\n> quoted\n\n---\n\n| k | v |\n| a | 1 |"
        );
    }

    /// A picked date reads as its day in UTC, whether its timestamp counts milliseconds or
    /// seconds, and one that is no number reads as written.
    #[test]
    fn a_date_reads_as_its_day() {
        for (timestamp, day) in [
            ("1582152559000", "2020-02-19"),
            ("1582152559", "2020-02-19"),
            ("-315619200000", "1960-01-01"),
            ("soon", "soon"),
        ] {
            let written = doc(json!([paragraph(json!([
                text("Ship by "),
                { "type": "date", "attrs": { "timestamp": timestamp } },
                text("."),
            ]))]));
            assert_eq!(to_text(&written), format!("Ship by {day}."), "{timestamp}");
        }
    }

    /// Struck text reads as struck, so what a person took back is not read as still asked
    /// for.
    #[test]
    fn struck_text_reads_as_struck() {
        let struck = |said: &str, other: Value| json!({ "type": "text", "text": said, "marks": [{ "type": "strike" }, other] });
        let link = json!({ "type": "link", "attrs": { "href": "https://x.example/d" } });
        let written = doc(json!([paragraph(json!([
            { "type": "text", "text": "Delete the old table", "marks": [{ "type": "strike" }] },
            text(" Keep it, not "),
            struck("rm", json!({ "type": "code" })),
            text(" or "),
            struck("this", link),
        ]))]));
        assert_eq!(
            to_text(&written),
            "~~Delete the old table~~ Keep it, not ~~`rm`~~ or ~~this~~ (https://x.example/d)"
        );
    }

    /// A checklist shows which items are done and which are open, whether an item holds a
    /// line or blocks, a list nested in it indented.
    #[test]
    fn a_task_list_shows_what_is_done() {
        let item = |state: &str, said: &str| json!({ "type": "taskItem", "attrs": { "state": state }, "content": [text(said)] });
        let block_item = |state: &str, said: &[&str]| {
            let blocks: Vec<Value> = said
                .iter()
                .map(|said| paragraph(json!([text(said)])))
                .collect();
            json!({ "type": "blockTaskItem", "attrs": { "state": state }, "content": blocks })
        };
        let written = doc(json!([{ "type": "taskList", "content": [
            item("DONE", "write"),
            { "type": "taskList", "content": [item("TODO", "test"), item("DONE", "read")] },
            item("TODO", "ship"),
            block_item("DONE", &["tag", "and push"]),
            block_item("TODO", &["announce"]),
        ] }]));
        assert_eq!(
            to_text(&written),
            "- [x] write\n  - [ ] test\n  - [x] read\n- [ ] ship\n\
             - [x] tag\n  and push\n- [ ] announce"
        );
    }

    /// An expand's title, when it has one, comes before what is inside it.
    #[test]
    fn an_expand_keeps_its_title() {
        let expand = |kind: &str, title: &str, said: &str| json!({ "type": kind, "attrs": { "title": title }, "content": [paragraph(json!([text(said)]))] });
        let written = doc(json!([
            expand("expand", "Logs", "it failed"),
            expand("nestedExpand", "Trace", "line 3"),
            expand("expand", "", "untitled"),
        ]));
        assert_eq!(
            to_text(&written),
            "Logs\nit failed\n\nTrace\nline 3\n\nuntitled"
        );
    }

    /// A node this module does not know keeps the text inside it.
    #[test]
    fn an_unknown_node_keeps_its_text() {
        let written = doc(json!([
            { "type": "panel", "attrs": { "panelType": "info" },
              "content": [paragraph(json!([text("in a panel")])), paragraph(json!([text("too")]))] },
            { "type": "somethingNew", "content": [text("loose "), text("words")] },
            paragraph(json!([{ "type": "gadget", "attrs": { "text": "labelled" } }])),
            { "type": "mediaSingle", "content": [{ "type": "media", "attrs": { "id": "f1" } }] },
        ]));
        assert_eq!(
            to_text(&written),
            "in a panel\ntoo\n\nloose words\n\nlabelled"
        );
    }
}
