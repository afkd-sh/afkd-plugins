#!/usr/bin/env python3
"""Write @afkd/telegram's Bot API types from the kept Bot API page.

@afkd/telegram covers Telegram's whole Bot API in Telegram's own terms. A copy of
https://core.telegram.org/bots/api of the plugin's version is kept at
`@afkd/telegram/bot-api/bot-api-10.5.html`, and this script reads it and writes

* between `# @bot-api begin` and `# @bot-api end` in `@afkd/telegram/afkd-plugin.toml`: every
  enum and struct the page's types, kinds and methods give, `telegram.Bot`, an `[[action]]`
  for every method of the page that `bot-api/bot-api-pending.txt` does not list, and the
  `Update` handle a `service(telegram)` claims;
* `@afkd/telegram/src/bot_api.json`, the schema the plugin's binary shapes and unshapes
  Telegram's JSON with: each struct's fields with their afkd types (a field-less one marked),
  each enum's Telegram word for every member, and each action's Telegram method, parameters
  (with the file kind of one that takes a file) and result. A field whose description says
  `attach://` (Telegram's own way to refer to a file uploaded in the same request) is marked
  `"attach": true`, and so is the field of a merged struct that any merged kind or object marks:
  the plugin uploads an absolute path in such a field as a multipart part.

So a later Bot API version is a new page, a regenerate and a diff. Run it from the repository
root, with the standard library alone:

    python3 -I tools/@afkd/telegram/gen-bot-api.py [--check | --methods]

`--check` writes nothing and fails if either output would change, which is what the plugin's
`bot-api-complete` test runs against the kept page. `--methods` prints the page's methods, one
to a line, in the page's order: `bot-api-pending.txt` is that list less the methods the plugin
calls, and the same test holds it so.

The rules, which the plugin's README writes out; `tests/bot-api-complete.rs` reads the page by
a scan of its own and holds the generator's types to it:

* `afkd_type`: an Optional field (its description starts "Optional.") is `T?`; `Integer` is
  `int`, `Float` `float`, `Boolean` and `True` `bool`, `String` `str`; `Array of X` is
  `list[X]`; `Integer or String` and `InputFile or String` are `str`, and so is a plain
  `InputFile`, which is no struct; the generator keeps the three apart, since a method's file
  parameter is uploaded from a path (`InputFile`, or `InputFile or String` when it holds one)
  where an `Integer or String` never is. A type Telegram gives no fields is no struct, and a
  field of it is `bool?`. Any other type is a struct of Telegram's name with Telegram's fields.
* `returns_of`: what a method gives back is read from the sentences of its description that say
  it returns: an object is its type, `Array of X` is `list[X]`, only `True` is nothing, and an
  object or `True` is `T?`; a result Telegram writes as `String` (and names no object) is `str`,
  and as `Integer` an `int`.
* `merge_kinds`: a type written as one of several kinds is one struct of its name holding every
  kind's fields, optional where not every kind has them, and each kind keeps its own struct. The
  field the kinds are told apart by (a `type` whose every kind says "always" or "must be" one
  word) is an enum of those words. A field or parameter typed as one of several objects, or a
  field whose type differs between kinds, is one struct of every one of those objects' fields.
* `enums`: a `String` whose description quotes two or more words is an enum of them, when each
  word gives its own Ada_Case member. The words are listed after "one of", "can be", "either",
  "must be" or "currently", or the first two are joined by "or" (`“quiz” or “regular”`). A
  description that lists its words in `<em>`, as `sendChatAction`'s `action`, quotes none, so
  its field stays a `str`.
"""

import html.parser
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[3]
PLUGIN = ROOT / "@afkd" / "telegram"
PAGE = PLUGIN / "bot-api" / "bot-api-10.5.html"
MANIFEST = PLUGIN / "afkd-plugin.toml"
SCHEMA = PLUGIN / "src" / "bot_api.json"
PENDING = PLUGIN / "bot-api" / "bot-api-pending.txt"
VERSION = "10.5"
BEGIN = "# @bot-api begin\n"
END = "# @bot-api end\n"

# The words afkd reserves (`afkd_lang::reserved_words`), which no declared name may be.
KEYWORDS = {
    "package", "import", "proc", "if", "else", "match", "for", "in", "return", "break",
    "continue", "with", "jailed", "parallel", "struct", "enum", "true", "false", "nil", "self",
    "mut", "ask", "test", "agent", "jail", "queue", "unqueue", "service", "sh", "exec", "len",
    "int", "float", "fail", "inspect", "ok",
}  # fmt: skip
# The parameters Telegram names for a reserved word, and the name an action takes them by
# instead. The binary sends the parameter as Telegram's own.
RENAMED = {"ok": "is_ok"}
# The fields Telegram tells kinds apart by, and so the ones a recurring set of words is named
# for its first type and not for the field alone.
GENERIC = {"type", "status", "source"}
HEADINGS = ("h3", "h4", "h6")
LINK, HREF, UNLINK = "", "", ""
SCALARS = {
    "Integer": ("int",),
    "Float": ("float",),
    "Float number": ("float",),
    "Boolean": ("bool",),
    "True": ("bool",),
    "String": ("str",),
    "InputFile": ("file",),
}
# The types that are a `str` in afkd, whatever Telegram calls them.
STRINGLY = ("str", "enum", "file", "file_or_str")


class Fail(Exception):
    """A page or a rule the generator cannot go on with, named in its message."""


# ---------------------------------------------------------------------------------------
# The page
# ---------------------------------------------------------------------------------------


def flat(text):
    """`text` without its link marks and with its spaces collapsed."""
    text = re.sub(f"{LINK}[^{HREF}]*{HREF}|{UNLINK}", "", text)
    return re.sub(r"\s+", " ", text).strip()


def links(text):
    """The anchors `text` links to, in order."""
    return re.findall(f"{LINK}#([^{HREF}]*){HREF}", text)


class Reader(html.parser.HTMLParser):
    """The page as a list of events: a heading, a paragraph, a list or a table.

    A link is kept in the text as `LINK href HREF text UNLINK`, so a sentence of a paragraph
    knows what it links to.
    """

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.events = []
        self.cap = None
        self.tag = None
        self.depth = 0
        self.anchor = None
        self.quote = 0
        self.table = None
        self.row = None
        self.items = None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if self.cap is not None:
            if tag == "a" and self.tag not in HEADINGS:
                self.cap.append(LINK + attrs.get("href", "") + HREF)
            elif tag == "a" and "name" in attrs:
                self.anchor = attrs["name"]
            elif tag == "br":
                self.cap.append(" ")
            elif tag == self.tag:
                self.depth += 1
        elif tag in HEADINGS or tag in ("p", "td", "th") or (tag == "li" and self.items is not None):
            self.cap, self.tag, self.depth, self.anchor = [], tag, 1, None
        elif tag == "table":
            self.table = {"head": [], "rows": []}
        elif tag == "tr":
            self.row = {"th": False, "cells": []}
        elif tag == "ul":
            self.items = []
        elif tag == "blockquote":
            self.quote += 1
        elif tag == "hr":
            self.events.append(("hr",))

    def handle_data(self, data):
        if self.cap is not None:
            self.cap.append(data)

    def handle_endtag(self, tag):
        if self.cap is not None:
            if tag == "a" and self.tag not in HEADINGS:
                self.cap.append(UNLINK)
            elif tag == self.tag:
                self.depth -= 1
                if self.depth == 0:
                    self.finish()
        elif tag == "tr" and self.table is not None and self.row is not None:
            if self.row["th"]:
                self.table["head"] = self.row["cells"]
            elif self.row["cells"]:
                self.table["rows"].append(self.row["cells"])
            self.row = None
        elif tag == "table" and self.table is not None:
            self.events.append(("table", self.table))
            self.table = None
        elif tag == "ul" and self.items is not None:
            self.events.append(("ul", self.items))
            self.items = None
        elif tag == "blockquote":
            self.quote -= 1

    def finish(self):
        text = re.sub(r"\s+", " ", "".join(self.cap)).strip()
        tag, anchor = self.tag, self.anchor
        self.cap = self.tag = self.anchor = None
        if tag in HEADINGS:
            self.events.append((tag, flat(text), anchor))
        elif tag == "p":
            self.events.append(("p", text, self.quote > 0))
        elif tag in ("td", "th"):
            if self.row is not None:
                self.row["th"] = self.row["th"] or tag == "th"
                self.row["cells"].append(text)
        elif tag == "li":
            self.items.append(text)


class Field:
    """One field of a type, or one parameter of a method."""

    def __init__(self, name, ty, optional, doc, attach=False):
        self.name = name
        self.ty = ty
        self.optional = optional
        self.doc = doc
        self.attach = attach  # Telegram fills it with `attach://<name>` for an uploaded file

    def copy(self, **changes):
        out = Field(self.name, self.ty, self.optional, self.doc, self.attach)
        for key, value in changes.items():
            setattr(out, key, value)
        return out


class Type:
    """A section of the page that is a type: its fields, or the kinds it is one of."""

    def __init__(self, name, desc):
        self.name = name
        self.desc = desc
        self.fields = []
        self.kinds = None
        self.plain = False


class Method:
    def __init__(self, name, desc):
        self.name = name
        self.desc = desc
        self.params = []
        self.results = []  # the anchors its return sentences link to
        self.sentences = []  # its return sentences, links marked


class Page:
    def __init__(self):
        self.types = {}
        self.methods = {}
        self.anchors = {}
        self.styles = []


def parse_type(text, fname):
    """The type a Type cell writes: `('int',)`, `('obj', 'Message')`, `('list', ty)`, or
    `('union', members, fname)` for one of several objects."""
    text = text.strip()
    if text.startswith("Array of "):
        return ("list", parse_type(text[len("Array of ") :], fname))
    names = [n for n in re.split(r",\s*|\s+or\s+|\s+and\s+", text) if n]
    if len(names) == 1:
        return SCALARS.get(names[0]) or ("obj", names[0])
    if set(names) == {"Integer", "String"}:
        return ("str",)
    if set(names) == {"InputFile", "String"}:
        return ("file_or_str",)  # a `str` too, but a path is uploaded where an id is not
    if any(n in SCALARS for n in names):
        raise Fail(f"field `{fname}` is typed `{text}`, which mixes a scalar with another type")
    return ("union", tuple(sorted(set(names))), fname)


def read_page(path):
    """Every `<h4>` section from "Getting updates" on, each placed as one of four things: a type
    with its Field/Type/Description table, a type written as one of several kinds, a type with
    no fields, or a method with its Parameter/Type/Required/Description table. A section it
    cannot place fails, named."""
    reader = Reader()
    reader.feed(path.read_text(encoding="utf-8"))
    events = reader.events
    start = next(
        (i for i, e in enumerate(events) if e[0] == "h3" and e[2] == "getting-updates"), None
    )
    if start is None:
        raise Fail("the page has no `Getting updates` section")
    page = Page()
    sections = []
    for event in events[start:]:
        if event[0] in ("h3", "hr"):  # the page's closing rule ends the last section
            sections.append(None)
        elif event[0] == "h4":
            sections.append({"name": event[1], "anchor": event[2], "events": []})
        elif event[0] == "h6":
            if sections and sections[-1] and sections[-1]["name"] == "Formatting options":
                if event[1].endswith(" style"):
                    page.styles.append(event[1][: -len(" style")])
        elif sections and sections[-1]:
            sections[-1]["events"].append(event)
    for section in filter(None, sections):
        name = section["name"]
        if " " in name:
            continue  # prose: "Formatting options", "Sending files"
        if not re.fullmatch(r"[A-Za-z][A-Za-z0-9]*", name):
            raise Fail(f"cannot place the section `{name}`")
        page.anchors[section["anchor"]] = name
        tables = [e[1] for e in section["events"] if e[0] == "table"]
        lists = [e[1] for e in section["events"] if e[0] == "ul"]
        paras = [e for e in section["events"] if e[0] == "p" and not e[2]]
        desc = flat(paras[0][1]) if paras else ""
        if len(tables) > 1:
            raise Fail(f"cannot place the section `{name}`: it has {len(tables)} tables")
        if name[0].islower():
            method = Method(name, desc)
            if tables:
                table = tables[0]
                if [flat(c) for c in table["head"]] != [
                    "Parameter",
                    "Type",
                    "Required",
                    "Description",
                ]:
                    raise Fail(f"cannot place the section `{name}`: its table is not a method's")
                for row in table["rows"]:
                    pname, ptype, required, pdesc = (flat(c) for c in row)
                    method.params.append(
                        Field(pname, parse_type(ptype, pname), required != "Yes", pdesc)
                    )
            for _, text, _ in paras:
                for sentence in re.split(r"(?<=[.!?])\s+(?=[A-Z])", text):
                    if re.search(r"\breturn", sentence, re.I):
                        method.results += links(sentence)
                        method.sentences.append(sentence)
            page.methods[name] = method
            continue
        ty = Type(name, desc)
        if tables:
            table = tables[0]
            if [flat(c) for c in table["head"]] != ["Field", "Type", "Description"]:
                raise Fail(f"cannot place the section `{name}`: its table is not a type's")
            for row in table["rows"]:
                fname, ftype, fdesc = (flat(c) for c in row)
                optional = fdesc.startswith("Optional.")
                if optional:
                    fdesc = fdesc[len("Optional.") :].strip()
                ty.fields.append(
                    Field(fname, parse_type(ftype, fname), optional, fdesc, "attach://" in fdesc)
                )
        # A list of kinds holds items that are only a link, `<a href="#chatmemberowner">`.
        kind_lists = [
            [flat(i) for i in items]
            for items in lists
            if items and all(i.startswith(LINK) and i.endswith(UNLINK) for i in items)
        ]
        if kind_lists:
            if tables:
                raise Fail(f"cannot place the section `{name}`: it has fields and kinds")
            if len(kind_lists) > 1:
                raise Fail(f"cannot place the section `{name}`: it has two lists of kinds")
            ty.kinds = kind_lists[0]
            # `RichText` is also sent as a plain string or an array of itself.
            ty.plain = re.search(r"\ba String\b", desc) is not None
        elif lists and not tables and any(not i.startswith(LINK) for i in lists[0]):
            raise Fail(f"cannot place the section `{name}`: a list that is not its kinds")
        page.types[name] = ty
    if "Update" not in page.types:
        raise Fail("the page has no `Update` type")
    if not page.styles:
        raise Fail("the page's `Formatting options` name no parse mode")
    return page


# ---------------------------------------------------------------------------------------
# Names
# ---------------------------------------------------------------------------------------


def camel(snake):
    """`parse_mode` as `ParseMode`."""
    return "".join(w[:1].upper() + w[1:] for w in snake.split("_") if w)


def lower_snake(name):
    return re.fullmatch(r"[a-z][a-z0-9]*(_[a-z0-9]+)*", name) is not None


def words(name):
    """The words of `name` as afkd breaks them (naming.rs `words`)."""
    out = []
    for piece in (p for p in name.split("_") if p):
        start = 0
        for i in range(1, len(piece)):
            prev, cur = piece[i - 1], piece[i]
            next_lower = i + 1 < len(piece) and "a" <= piece[i + 1] <= "z"
            breaks = "A" <= cur <= "Z" and (
                "a" <= prev <= "z" or (("A" <= prev <= "Z") or prev.isdigit()) and next_lower
            )
            if breaks:
                out.append(piece[start:i])
                start = i
        out.append(piece[start:])
    return out


def ada_spell(name):
    return "_".join(w[0].upper() + w[1:].lower() for w in words(name))


def member(value):
    """Telegram's `value` as an Ada_Case member: split at `_` and at a lower-to-upper turn,
    each word capitalised. `None` for a value that gives no Ada_Case member."""
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*", value):
        return None
    parts = []
    for piece in (p for p in value.split("_") if p):
        start = 0
        for i in range(1, len(piece)):
            if "a" <= piece[i - 1] <= "z" and "A" <= piece[i] <= "Z":
                parts.append(piece[start:i])
                start = i
        parts.append(piece[start:])
    out = "_".join(p[0].upper() + p[1:].lower() for p in parts)
    return out if ada_spell(out) == out else None


def members_of(values):
    """The members of an enum of `values`, or `None` when the values do not each give one
    distinct Ada_Case member."""
    out = [member(v) for v in values]
    if None in out or len(set(out)) != len(out):
        return None
    return out


class Enum:
    def __init__(self, name, values, members):
        self.name = name
        self.values = values
        self.members = members
        self.unknown = False


# ---------------------------------------------------------------------------------------
# The model: types, kinds, enums and unions
# ---------------------------------------------------------------------------------------


def objects(ty):
    """The object names a type holds, through lists."""
    if ty[0] == "list":
        return objects(ty[1])
    if ty[0] == "obj":
        return [ty[1]]
    if ty[0] == "union":
        return list(ty[1])
    return []


def show(ty):
    if ty[0] == "list":
        return f"list[{show(ty[1])}]"
    if ty[0] == "union":
        return " or ".join(ty[1])
    return ty[1] if ty[0] in ("obj", "enum") else ty[0]


def unions_of(ty):
    if ty[0] == "list":
        return unions_of(ty[1])
    return [ty] if ty[0] == "union" else []


class Model:
    def __init__(self, page):
        self.page = page
        self.types = page.types
        self.enums = {}
        self.structs = {}  # name -> [Field], in the order they are written
        self.unions = {}  # (members, fname) -> struct name
        self.fieldless = {
            n
            for n, t in page.types.items()
            if not t.fields and not t.kinds and n not in ("InputFile", "Update")
        }
        self.kind_of = {}  # a kind's name -> the type it is one of
        self.discriminators = {}  # a type of kinds -> {field: [words]}


def merge_ty(a, b, fname, owner):
    """The one type two kinds' `fname` fields share."""
    if a == b:
        return a
    if a[0] == "list" and b[0] == "list":
        return ("list", merge_ty(a[1], b[1], fname, owner))
    if a[0] in ("obj", "union") and b[0] in ("obj", "union"):
        names = sorted(set(objects(a)) | set(objects(b)))
        return ("obj", names[0]) if len(names) == 1 else ("union", tuple(names), fname)
    if a[0] in STRINGLY and b[0] in STRINGLY:
        return ("str",)
    raise Fail(f"`{owner}.{fname}`: its kinds type it `{show(a)}` and `{show(b)}`")


def merge_fields(owner, lists):
    """One field list holding every field of `lists`, optional where not every list has it."""
    order, seen = [], {}
    for fields in lists:
        for f in fields:
            if f.name not in seen:
                seen[f.name] = []
                order.append(f.name)
            seen[f.name].append(f)
    out = []
    for name in order:
        fs = seen[name]
        ty = fs[0].ty
        for f in fs[1:]:
            ty = merge_ty(ty, f.ty, name, owner)
        out.append(
            Field(
                name,
                ty,
                len(fs) < len(lists) or any(f.optional for f in fs),
                fs[0].doc,
                any(f.attach for f in fs),
            )
        )
    return out


def single_word(doc):
    """The one word a kind's field says it always is: `always “user”`, `must be photo`."""
    found = re.search(r"(?:always|must be)\s+(?:“([^”]+)”|([A-Za-z0-9_]+))\.?$", doc)
    return (found.group(1) or found.group(2)) if found else None


def check_names(m):
    for ty in m.types.values():
        for f in ty.fields:
            if f.name in KEYWORDS:
                raise Fail(f"`{ty.name}.{f.name}` is named for an afkd keyword")
            if not lower_snake(f.name):
                raise Fail(f"`{ty.name}.{f.name}` is not lower_snake")
    for ty in m.types.values():
        for kind in ty.kinds or []:
            if kind not in m.types or not m.types[kind].fields:
                raise Fail(f"`{ty.name}` is one of `{kind}`, which the page gives no fields")
            m.kind_of.setdefault(kind, []).append(ty.name)


def listed_values(doc):
    """The words a description lists as the values of its `String`: two or more distinct quoted
    words, the first after "one of", "can be", "either", "must be" or "currently", or the
    first two joined by "or" (`“quiz” or “regular”`)."""
    first = doc.find("“")
    if first < 0:
        return None
    said = re.search(r"\b(one of|can be|either|must be|currently)\b", doc[:first], re.I)
    if not said and not re.match("“[^”]+” or “", doc[first:]):
        return None
    values = list(dict.fromkeys(re.findall("“([^”]+)”", doc[first:])))
    return values if len(values) >= 2 else None


def enums(m):
    """The enums: a kinds type's discriminator, `parse_mode`, `allowed_updates`, and every
    `String` whose description quotes two or more words. Each field it gives an enum is retyped."""
    page = m.page
    # What kinds are told apart by: a field every kind has and says it always is one word.
    for ty in m.types.values():
        if not ty.kinds:
            continue
        found = {}
        for f in m.types[ty.kinds[0]].fields:
            ws = []
            for kind in ty.kinds:
                other = next((g for g in m.types[kind].fields if g.name == f.name), None)
                word = single_word(other.doc) if other and other.ty == ("str",) else None
                if word is None:
                    break
                ws.append(word)
            else:
                found[f.name] = list(dict.fromkeys(ws))
        m.discriminators[ty.name] = found

    def add(name, values):
        members = members_of(values)
        if members is None:
            return None
        if name in m.enums and m.enums[name].values != values:
            raise Fail(
                f"two enums are named `{name}`: {m.enums[name].values} and {values}"
            )
        m.enums[name] = Enum(name, values, members)
        return ("enum", name)

    candidates = []  # (owner, field, values)
    holders = [(t.name, t.fields) for t in m.types.values()] + [
        (camel_method(x.name), x.params) for x in page.methods.values()
    ]
    update = [f.name for f in m.types["Update"].fields if f.name != "update_id"]
    for parent, found in m.discriminators.items():
        for fname, values in found.items():
            add(parent + camel(fname), values)
    for owner, fields in holders:
        # A kind of several types is told apart as the one its name starts with tells it
        # apart (`InputMedia` for `InputMediaPhoto`), or else the first.
        parents = m.kind_of.get(owner, [None])
        parent = next((p for p in parents if p and owner.startswith(p)), parents[0])
        for f in fields:
            if f.ty == ("str",) and parent and f.name in m.discriminators[parent]:
                name = parent + camel(f.name)
                f.ty = ("enum", name) if name in m.enums else f.ty
            elif f.ty == ("str",) and re.fullmatch(r"(\w+_)?parse_mode", f.name):
                f.ty = add("ParseMode", page.styles) or f.ty
            elif f.ty == ("list", ("str",)) and f.name == "allowed_updates":
                inner = add("UpdateType", update)
                f.ty = ("list", inner) if inner else f.ty
            elif f.ty == ("str",):
                values = listed_values(f.doc)
                if values and members_of(values):
                    candidates.append((owner, f, values))
    # A set of words is named for its type and field; where the same set recurs under one field
    # it is named for the field alone, but under `type`, `status` or `source` for the first
    # type that holds it, which every other holder shares.
    groups = {}
    for owner, f, values in candidates:
        groups.setdefault((f.name, frozenset(values)), []).append((owner, f, values))
    named = {holds[0][0] + camel(fname) for (fname, _), holds in groups.items()}
    for (fname, _), holds in groups.items():
        owner, _, values = holds[0]
        name = owner + camel(fname)
        # (Unless another set of words already has that name: `Chat`'s `type`.)
        if len(holds) > 1 and fname not in GENERIC and camel(fname) not in named | set(m.enums):
            name = camel(fname)
        ty = add(name, values)
        for _, f, _ in holds:
            f.ty = ty


def camel_method(name):
    return name[0].upper() + name[1:]


def merge_kinds(m):
    """Every type of kinds becomes one struct of every kind's fields; each kind keeps its own."""
    for name, ty in m.types.items():
        if ty.kinds:
            ty.fields = merge_fields(name, [m.types[k].fields for k in ty.kinds])
            for f in ty.fields:
                if f.name in m.discriminators[name] and name + camel(f.name) in m.enums:
                    f.ty = ("enum", name + camel(f.name))


def unions(m):
    """The struct each field or parameter typed as one of several objects becomes, named for
    its type and field, or its method and parameter, and for the field or parameter alone where
    the same set recurs under it."""
    seen = {}  # (members, fname) -> [owner...]

    def note(ty, fname, owner):
        for u in unions_of(ty):
            owners = seen.setdefault((u[1], u[2]), [])
            if owner not in owners:
                owners.append(owner)

    for ty in m.types.values():
        if ty.name != "Update":
            for f in ty.fields:
                note(f.ty, f.name, ty.name)
    for method in m.page.methods.values():
        for f in method.params:
            note(f.ty, f.name, camel_method(method.name))
    names = {}

    def name_all():
        for key, owners in list(seen.items()):
            if key in names:
                continue
            members, fname = key
            names[key] = camel(fname) if len(owners) > 1 else owners[0] + camel(fname)

    name_all()
    m.unions = names
    # A struct of one of several objects may hold a union of its own; those are named for the
    # struct and the field.
    built = {}
    queue = list(names)
    while queue:
        key = queue.pop(0)
        members, fname = key
        name = names[key]
        lists = []
        for member_name in members:
            held = m.types.get(member_name)
            if held is None or not held.fields:
                raise Fail(f"`{name}` holds `{member_name}`, which has no fields")
            lists.append(held.fields)
        fields = merge_fields(name, lists)
        built[name] = fields
        for f in fields:
            for u in unions_of(f.ty):
                ukey = (u[1], u[2])
                if ukey not in names:
                    names[ukey] = name + camel(u[2])
                    queue.append(ukey)
    m.union_structs = built


def build(page):
    m = Model(page)
    check_names(m)
    enums(m)
    merge_kinds(m)
    unions(m)
    for name, ty in m.types.items():
        if name in ("Update", "InputFile") or name in m.fieldless:
            continue
        m.structs[name] = ty.fields
    for name, fields in m.union_structs.items():
        if name in m.types:
            raise Fail(f"the struct for one of several objects, `{name}`, is a Bot API type")
        m.structs[name] = fields
    taken = {}
    for name in list(m.structs) + list(m.enums) + ["Update", "Bot"]:
        if name in taken or (name in ("Bot", "Error") and name in m.structs):
            raise Fail(f"`{name}` is named twice")
        taken[name] = True
    for name in m.structs:
        for f in m.structs[name]:
            for obj in objects(f.ty):
                if obj not in m.types:
                    raise Fail(f"`{name}.{f.name}` is typed `{obj}`, which the page does not give")
                if obj == "Update":
                    raise Fail(f"`{name}.{f.name}` is typed `Update`, which is a handle")
    for f in m.types["Update"].fields:
        for obj in objects(f.ty):
            if obj not in m.types:
                raise Fail(f"`Update.{f.name}` is typed `{obj}`, which the page does not give")
    cycle(m)
    unknowns(m)
    return m


def cycle(m):
    """A struct may reach itself only behind a `?` or a list, or no value of it is finite."""

    def reaches(target, name, path, seen):
        for f in m.structs.get(name, []):
            if f.optional or f.ty[0] == "list":
                continue
            for obj in required_structs(m, f.ty):
                path.append(f.name)
                if obj == target:
                    return True
                if obj not in seen:
                    seen.add(obj)
                    if reaches(target, obj, path, seen):
                        return True
                path.pop()
        return False

    for name in m.structs:
        path = []
        if reaches(name, name, path, {name}):
            raise Fail(f"`{name}` reaches itself through `{'.'.join(path)}`, with no `?` or list")


def required_structs(m, ty):
    if ty[0] == "obj" and ty[1] in m.structs:
        return [ty[1]]
    if ty[0] == "union":
        return [m.unions[(ty[1], ty[2])]]
    return []


def struct_refs(m, ty):
    """Every struct a type holds, through lists, as the structs are named."""
    if ty[0] == "list":
        return struct_refs(m, ty[1])
    if ty[0] == "obj" and ty[1] in m.structs:
        return [ty[1]]
    if ty[0] == "union":
        return [m.unions[(ty[1], ty[2])]]
    return []


def unknowns(m):
    """An enum used in a type reachable from `Update` or from a method's result also has an
    `Unknown` member, which a word newer than this Bot API version reads as."""
    roots = []
    for f in m.types["Update"].fields:
        roots += struct_refs(m, f.ty)
    for method in m.page.methods.values():
        roots += [m.page.anchors[a] for a in method.results if a in m.page.anchors]
    seen = set()
    while roots:
        name = roots.pop()
        if name in seen or name not in m.structs:
            continue
        seen.add(name)
        for f in m.structs[name]:
            ty = f.ty[1] if f.ty[0] == "list" else f.ty
            if ty[0] == "enum":
                m.enums[ty[1]].unknown = True
            roots += struct_refs(m, f.ty)
    for e in m.enums.values():
        if e.unknown and "Unknown" not in e.members:
            e.members = e.members + ["Unknown"]
            e.has_extra = True


# ---------------------------------------------------------------------------------------
# afkd types and the outputs
# ---------------------------------------------------------------------------------------


def afkd_type(m, ty, optional):
    """The afkd type of a field of Telegram type `ty`."""

    def base(ty):
        kind = ty[0]
        if kind == "list":
            return f"list[{base(ty[1]).rstrip('?')}]"
        if kind in ("int", "float", "bool", "str"):
            return kind
        if kind in ("file", "file_or_str"):
            return "str"
        if kind == "enum":
            return ty[1]
        if kind == "union":
            return m.unions[(ty[1], ty[2])]
        if ty[1] in m.fieldless:
            return "bool?"
        return ty[1]

    text = base(ty)
    if text.endswith("?"):
        return text
    return text + "?" if optional else text


def returns_of(m, method):
    """The afkd type of what `method` gives back, read from the sentences of its description
    that say it returns something, or `None` for a method that gives nothing: an object is its
    type, `Array of X` is `list[X]`, only `True` is nothing, and an object or `True` is `T?`.
    A sentence that says "return" and names no object and no `True` is not about the result
    (the 429 `close` may return), unless it says `String` (`exportChatInviteLink` returns the
    link "as String") or `Integer` (`getChatMemberCount` returns the count) and the method has no
    other result: then the result is `str`, or `int`."""
    objs, array, true, string, integer = [], False, False, False, False
    for sentence in method.sentences:
        found = [
            m.page.anchors[a]
            for a in links(sentence)
            if m.page.anchors.get(a) in m.types
        ]
        says_true = re.search(r"\bTrue\b", flat(sentence)) is not None
        if not found and not says_true:
            string = string or re.search(r"\bString\b", flat(sentence)) is not None
            integer = integer or re.search(r"\bInteger\b", flat(sentence)) is not None
            continue
        objs += found
        array = array or re.search(r"\bArray of\b", flat(sentence)) is not None
        true = true or says_true
    if len(set(objs)) > 1:
        raise Fail(f"`{method.name}` returns {sorted(set(objs))}: it has more than one result")
    if not objs and not true and not string and not integer:
        raise Fail(f"cannot place what `{method.name}` returns")
    if not objs and not true and string and integer:
        raise Fail(f"`{method.name}` returns both a String and an Integer")
    if not objs and string and not true:
        return "str"
    if not objs and integer and not true:
        return "int"
    if not objs:
        return None
    name = objs[0]
    if name not in m.structs and name != "Update":
        raise Fail(f"`{method.name}` returns `{name}`, which is no struct of the manifest")
    if array:
        return f"list[{name}]"
    return name + "?" if true else name


def read_pending(page):
    """The methods `bot-api-pending.txt` lists, in its order: the ones no action is written for."""
    pending = [
        line.strip()
        for line in PENDING.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    for name in pending:
        if name not in page.methods:
            raise Fail(f"{PENDING.relative_to(ROOT)} lists `{name}`, which the page has no method of")
    return pending


def snake(method):
    """`sendMessage` as `send_message`."""
    return re.sub(r"(?<=.)([A-Z])", lambda c: "_" + c.group(1), method).lower()


def doc_of(text, fallback):
    clause = re.split(r"[.;:](?:\s|$)", text.replace("\n", " "))[0]
    clause = re.sub(r"\s+", " ", clause.replace("#", "").replace('"', "'").replace("\\", ""))
    clause = clause.strip()[:80].rstrip(" ,.;:")
    return clause or fallback


def toml_str(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def struct_lines(m, name, fields):
    out = ["[[struct]]", f"name = {toml_str(name)}", ""]
    for f in fields:
        out += [
            "  [[struct.field]]",
            f"  name = {toml_str(f.name)}",
            f"  type = {toml_str(afkd_type(m, f.ty, f.optional))}",
            "",
        ]
    return out


def is_fieldless(ty, m):
    """Whether `ty` is a type Telegram gives no fields, which afkd holds as a `bool?`."""
    return ty[0] == "obj" and ty[1] in m.fieldless


def schema_field(m, f):
    """A field as the schema writes it: its name and afkd type, and that it is a field-less
    object Telegram writes as `{}`."""
    out = {"name": f.name, "type": afkd_type(m, f.ty, f.optional)}
    if is_fieldless(f.ty, m):
        out["fieldless"] = True
    if f.attach:
        out["attach"] = True
    return out


def action_lines(m, method):
    """The `[[action]]` of `method`, and its entry in the schema's `methods`."""
    name = snake(method.name)
    returns = returns_of(m, method)
    out = [
        "[[action]]",
        f"name = {toml_str(name)}",
        f"doc = {toml_str(doc_of(method.desc, name))}",
    ]
    if returns:
        out.append(f"returns = {toml_str(returns)}")
    out += [
        "",
        "  [[action.param]]",
        '  name = "bot"',
        '  doc = "The bot to call as"',
        '  type = "Bot"',
        "  required = true",
        "",
    ]
    params = []
    for f in method.params:
        name = RENAMED.get(f.name, f.name)
        if name in KEYWORDS or name == "bot" or not lower_snake(name):
            raise Fail(f"`{method.name}.{f.name}` cannot be an action parameter")
        ty = afkd_type(m, f.ty, False).rstrip("?")
        out += [
            "  [[action.param]]",
            f"  name = {toml_str(name)}",
            f"  doc = {toml_str(doc_of(f.doc, f.name))}",
            f"  type = {toml_str(ty)}",
            "  named_only = true",
        ]
        if not f.optional:
            out.append("  required = true")
        out.append("")
        param = {"name": name, "type": ty}
        if name != f.name:
            param["wire"] = f.name
        if f.ty[0] == "file":
            param["file"] = "path"
        elif f.ty[0] == "file_or_str":
            param["file"] = "path_or_id"
        params.append(param)
    return out, {"method": method.name, "params": params, "returns": returns}


def write_outputs(m, pending):
    """The manifest's generated block, and the schema's text."""
    out = [
        BEGIN.rstrip("\n"),
        f"# Bot API {VERSION}, written by tools/@afkd/telegram/gen-bot-api.py from",
        "# @afkd/telegram/bot-api/bot-api-10.5.html. Do not edit by hand: regenerate.",
        "",
        "# The bot a call is made as: every action takes it first.",
        "[[struct]]",
        'name = "Bot"',
        "",
        "  [[struct.field]]",
        '  name = "token"',
        '  type = "str"',
        "  secret = true",
        "",
        "  [[struct.field]]",
        '  name = "base_url"',
        '  type = "str"',
        '  default = "https://api.telegram.org"',
        "",
    ]
    for name in sorted(m.enums):
        e = m.enums[name]
        out += [
            "[[enum]]",
            f"name = {toml_str(name)}",
            "values = [" + ", ".join(toml_str(x) for x in e.members) + "]",
            "",
        ]
    for name, fields in m.structs.items():
        out += struct_lines(m, name, fields)
    out += [
        "# The Bot API's own methods, one action each, named in lower_snake: every one the page",
        "# has but the ones `bot-api-pending.txt` still lists.",
        "",
    ]
    schema_methods = {}
    for method in m.page.methods.values():
        if method.name in pending:
            continue
        lines, entry = action_lines(m, method)
        out += lines
        schema_methods[snake(method.name)] = entry
    out += [
        "# The update a `service(telegram)` claims, Telegram's own `Update`: its id is the",
        "# update_id and its key `telegram:<bot id>/<update_id>`.",
        "[[handle]]",
        'name = "Update"',
        "",
    ]
    schema_handle = []
    for f in m.types["Update"].fields:
        ty = afkd_type(m, f.ty, f.optional)
        out += [
            "  [[handle.field]]",
            f"  name = {toml_str(f.name)}",
            f"  doc = {toml_str(doc_of(f.doc, f.name))}",
            f"  type = {toml_str(ty)}",
            "",
        ]
        schema_handle.append(schema_field(m, f))
    out.append(END.rstrip("\n"))
    block = "\n".join(out) + "\n"

    plain = sorted(n for n, t in m.types.items() if t.plain)
    lines = ["{", f'"version": {json.dumps(VERSION)},', f'"plain": {json.dumps(plain)},']
    lines.append('"handle": {')
    lines.append('"Update": ' + json.dumps(schema_handle, separators=(",", ":")))
    lines.append("},")
    lines.append('"structs": {')
    entries = []
    for name, fields in m.structs.items():
        body = [schema_field(m, f) for f in fields]
        entries.append(f"{json.dumps(name)}: " + json.dumps(body, separators=(",", ":")))
    lines.append(",\n".join(entries))
    lines.append("},")
    lines.append('"enums": {')
    entries = []
    for name in sorted(m.enums):
        e = m.enums[name]
        words = [[mem, val] for mem, val in zip(e.members, e.values)]
        entries.append(
            f"{json.dumps(name)}: "
            + json.dumps({"unknown": e.unknown, "words": words}, separators=(",", ":"))
        )
    lines.append(",\n".join(entries))
    lines.append("},")
    lines.append('"methods": {')
    entries = [
        f"{json.dumps(name)}: " + json.dumps(entry, separators=(",", ":"))
        for name, entry in schema_methods.items()
    ]
    lines.append(",\n".join(entries))
    lines.append("}")
    lines.append("}")
    return block, "\n".join(lines) + "\n"


def splice(manifest, block):
    begin = manifest.find(BEGIN)
    end = manifest.find(END)
    if begin < 0 or end < begin:
        raise Fail(f"{MANIFEST.relative_to(ROOT)} has no `{BEGIN.strip()}` and `{END.strip()}`")
    return manifest[:begin] + block + manifest[end + len(END) :]


def main(argv):
    unknown = [a for a in argv if a not in ("--check", "check", "--methods", "methods")]
    if unknown:
        raise Fail(f"usage: gen-bot-api.py [--check | --methods]; not {unknown[0]}")
    argv = ["--" + a.lstrip("-") for a in argv]
    page = read_page(PAGE)
    if "--methods" in argv:
        print("\n".join(page.methods))
        return 0
    m = build(page)
    block, schema = write_outputs(m, read_pending(page))
    manifest = MANIFEST.read_text(encoding="utf-8")
    spliced = splice(manifest, block)
    if "--check" in argv:
        on_disk = SCHEMA.read_text(encoding="utf-8") if SCHEMA.exists() else None
        stale = [
            str(path.relative_to(ROOT))
            for path, want, have in ((MANIFEST, spliced, manifest), (SCHEMA, schema, on_disk))
            if want != have
        ]
        if stale:
            raise Fail("would change " + " and ".join(stale) + "; run the generator")
        return 0
    MANIFEST.write_text(spliced, encoding="utf-8")
    SCHEMA.write_text(schema, encoding="utf-8")
    print(
        f"Bot API {VERSION}: {len(m.structs)} structs, {len(m.enums)} enums, "
        f"{len(page.methods)} methods"
    )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Fail as problem:
        print(f"gen-bot-api: {problem}", file=sys.stderr)
        sys.exit(1)
