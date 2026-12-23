#!/usr/bin/env python3
"""Trim Atlassian's Jira Cloud OpenAPI document to what @afkd/jira calls.

`@afkd/jira`'s tests run against a stand-in for Jira that holds every request and reply to
`@afkd/jira/tests/openapi.json`, this script's output. It keeps each operation the plugin
calls with its parameters, scopes, request body, statuses, example replies and every schema
they name, and records where the document came from and when. Prose descriptions are
dropped.

So a new call is a new line in `OPERATIONS`, the document fetched again from `SOURCE`, a
regenerate and a diff. Run it from the repository root, with the standard library alone:

    python3 -I tools/@afkd/jira/trim_openapi.py <downloaded> <out> <date fetched>
"""

import json
import pathlib
import sys

SOURCE = "https://developer.atlassian.com/cloud/jira/platform/swagger-v3.v3.json"

ISSUE = "/rest/api/3/issue/{issueIdOrKey}"

# Every operation the plugin calls.
OPERATIONS = [
    ("get", "/rest/api/3/myself"),
    ("get", "/rest/api/3/serverInfo"),
    ("get", "/rest/api/3/field"),
    ("get", "/rest/api/3/search/jql"),
    ("get", ISSUE),
    ("get", ISSUE + "/comment"),
    ("post", ISSUE + "/comment"),
    ("put", ISSUE + "/comment/{id}"),
    ("delete", ISSUE + "/comment/{id}"),
    ("get", ISSUE + "/transitions"),
    ("post", ISSUE + "/transitions"),
    ("post", ISSUE + "/attachments"),
]

KEPT = [
    "operationId",
    "parameters",
    "requestBody",
    "responses",
    "security",
    "x-atlassian-oauth2-scopes",
]


def without_prose(node):
    """`node` without its `description` texts. A property named `description` is a schema,
    not a text, and stays."""
    if isinstance(node, dict):
        return {
            key: without_prose(value)
            for key, value in node.items()
            if not (key == "description" and isinstance(value, str))
        }
    if isinstance(node, list):
        return [without_prose(item) for item in node]
    return node


def references(node):
    """The names of the component schemas `node` refers to."""
    if isinstance(node, dict):
        reference = node.get("$ref")
        if isinstance(reference, str):
            yield reference.removeprefix("#/components/schemas/")
        for value in node.values():
            yield from references(value)
    elif isinstance(node, list):
        for item in node:
            yield from references(item)


def trimmed(document, fetched):
    paths = {}
    for method, path in OPERATIONS:
        operation = document["paths"][path][method]
        kept = {key: operation[key] for key in KEPT if key in operation}
        paths.setdefault(path, {})[method] = kept

    schemas = {}
    wanted = list(references(paths))
    while wanted:
        name = wanted.pop()
        if name not in schemas:
            schemas[name] = document["components"]["schemas"][name]
            wanted.extend(references(schemas[name]))

    return {
        "x-source": SOURCE,
        "x-fetched": fetched,
        "info": {
            "title": document["info"]["title"],
            "version": document["info"]["version"],
        },
        "paths": without_prose(paths),
        "components": {"schemas": without_prose(dict(sorted(schemas.items())))},
    }


def main(downloaded, out, fetched):
    document = json.loads(pathlib.Path(downloaded).read_text(encoding="utf-8"))
    kept = trimmed(document, fetched)
    text = json.dumps(kept, indent=1, ensure_ascii=False) + "\n"
    target = pathlib.Path(out)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text, encoding="utf-8")
    print(f"{len(OPERATIONS)} operations, {len(kept['components']['schemas'])} schemas, "
          f"{len(text.encode())} bytes")


if __name__ == "__main__":
    main(*sys.argv[1:])
