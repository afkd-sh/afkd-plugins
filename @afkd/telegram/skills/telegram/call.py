#!/usr/bin/env python3
# call.py — call any method of the Telegram Bot API by its name.
#
# It calls the method named by its first argument, in Telegram's own lowerCamel (`sendGame`,
# `getGameHighScores`, `setPassportDataErrors`), with the parameters its optional second
# argument gives as a JSON object (`{}` by default), exactly as the Bot API documents them, and
# prints the result as JSON: the object or list Telegram answers, or `true`. It sends no file
# part: a parameter that takes a file takes a file id or a URL. A 429 is waited out, and a
# refusal of Telegram's is passed on, exit 1 naming it. It reads TELEGRAM_BOT_TOKEN and
# TELEGRAM_API_URL, and nothing of the run's chat: the parameters name it. A method name that
# is not lowerCamel, and a second argument that is not a JSON object, are refused (exit 2)
# before any request.

import argparse
import json
import os
import re
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "lib"))

import telegram_api as telegram  # noqa: E402

# A Bot API method's name: lowerCamel, letters and digits.
METHOD = re.compile(r"[a-z][A-Za-z0-9]*")


def parameters(text):
    """The JSON object `text` holds; exits 2 when it is JSON of any other kind, or none."""
    try:
        params = json.loads(text)
    except ValueError as e:
        telegram.die(f"the parameters are not JSON: {e}", 2)
    if not isinstance(params, dict):
        telegram.die("the parameters are not a JSON object", 2)
    return params


def main():
    parser = argparse.ArgumentParser(description="Call a method of the Bot API.")
    parser.add_argument("method", help="the method's name as Telegram writes it, as sendGame")
    parser.add_argument(
        "params", nargs="?", default="{}", help="its parameters, a JSON object (default {})"
    )
    args = parser.parse_args()
    if not METHOD.fullmatch(args.method):
        telegram.die(f"{args.method!r} is not a Bot API method's name (lowerCamel)", 2)
    params = parameters(args.params)

    result = telegram.call("call", args.method, params)
    print(json.dumps(result))


if __name__ == "__main__":
    telegram.run(main)
