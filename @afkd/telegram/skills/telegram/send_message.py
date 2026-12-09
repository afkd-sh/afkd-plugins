#!/usr/bin/env python3
# send_message.py — send a text to the run's Telegram chat, or reply to the message it works.
#
# It sends its one argument, verbatim, to the chat the run works in, or to --chat-id, as the
# Bot API's `sendMessage` does. With --reply the text is a reply (`reply_parameters`) to the
# message the run was handed, or to --message, and only the first part of a split text
# replies. A text over Telegram's 4096 UTF-16 units goes as several messages, each cut after a
# newline where it can be, and a 429 is waited out. It prints the id of every message it sent,
# so a later edit_message_text.py or delete_message.py can name one. It reads
# TELEGRAM_BOT_TOKEN, TELEGRAM_API_URL and TELEGRAM_CHAT_ID, and with --reply
# TELEGRAM_MESSAGE_ID. It refuses SKILL.md's placeholders (exit 2) before any request, as it
# does --message without --reply, and exits 1 naming any failure.

import argparse
import os
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "lib"))

import telegram_api as telegram  # noqa: E402

PLACEHOLDERS = ("<REPLACE WITH YOUR MESSAGE>", "<REPLACE WITH YOUR REPLY>")


def main():
    parser = argparse.ArgumentParser(description="Send a text to the chat, or reply to a message.")
    parser.add_argument("text", help="the message, verbatim")
    parser.add_argument(
        "--reply",
        action="store_true",
        help=f"reply to the message of the run (${telegram.ENV_MESSAGE_ID}) or --message",
    )
    telegram.add_message_arg(parser)
    telegram.add_chat_arg(parser)
    args = parser.parse_args()
    if args.message and not args.reply:
        parser.error("--message names the message --reply replies to")
    for placeholder in PLACEHOLDERS:
        telegram.refuse_placeholder(args.text, placeholder)

    chat = telegram.chat_ref(args)
    reply_to = telegram.message_ref(args) if args.reply else None
    for sent in telegram.send_text("send_message", chat, args.text, reply_to=reply_to):
        print(f"send_message.py: sent message {sent} to chat {chat}")


if __name__ == "__main__":
    telegram.run(main)
